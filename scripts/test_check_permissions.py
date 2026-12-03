#!/usr/bin/env python3
"""Non-skipping POSIX permission gate for serial/parallel check reports.

An ordinary runner uses its current identity. A root runner drops only child
processes to numeric uid/gid 65534, with no account creation or elevation.
Both paths must prove that real file reads and directory access are denied.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from author_test_support import ROOT, file_identity, resolve_binary


PERMISSION_PROBE = """
import errno
import json
import os
from pathlib import Path
import sys

paths = [Path(value) for value in sys.argv[1:]]
operations = [
    ("file_read", lambda: paths[0].read_bytes()),
    ("directory_read", lambda: os.listdir(paths[1])),
    ("directory_search", lambda: (paths[2] / "nested").stat()),
]
denied = {}
for name, operation in operations:
    try:
        operation()
    except PermissionError as error:
        if error.errno not in (errno.EACCES, errno.EPERM):
            raise
        denied[name] = error.errno
    else:
        raise SystemExit(name + " was not denied; permission coverage is unavailable")
print(json.dumps({"uid": os.geteuid(), "gid": os.getegid(), "denied": denied}))
"""


class CheckPermissions(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if os.name != "posix":
            raise RuntimeError("The permission gate requires POSIX; it must not be skipped")
        original = resolve_binary(os.environ.get("TBLGEN"))
        cls.identity = file_identity(original)
        # /tmp avoids private workspace ancestors when a root CI runner drops
        # its child identity. The tested executable is an identical byte copy.
        cls.temp = tempfile.TemporaryDirectory(prefix="tblgen-permissions-", dir="/tmp")
        cls.addClassCleanup(cls.temp.cleanup)
        cls.work = Path(cls.temp.name)
        cls.work.chmod(0o755)
        cls.binary = cls.work / "tblgen"
        shutil.copyfile(original, cls.binary)
        cls.binary.chmod(0o755)
        if file_identity(cls.binary)["sha256"] != cls.identity["sha256"]:
            raise RuntimeError("Permission-test binary differs from the selected TBLGEN")
        cls.tree = cls.work / "tree"
        cls.tree.mkdir(mode=0o755)
        cls.tree.chmod(0o755)
        cls.left = cls.tree / "a.action.ts"
        cls.right = cls.tree / "z.action.ts"
        for path in (cls.left, cls.right):
            path.write_text("export function run() {}\n", encoding="utf-8")
            path.chmod(0o644)
        cls.unreadable = cls.tree / "m-unreadable.tbl"
        shutil.copyfile(ROOT / "tests/fixtures/dataflow_sql.tbl", cls.unreadable)
        cls.blocked = cls.tree / "blocked"
        cls.search_denied = cls.tree / "search-denied"
        cls.hidden = cls.tree / ".hidden"
        cls.modules = cls.tree / "node_modules"
        for path in (cls.blocked, cls.search_denied, cls.hidden, cls.modules):
            path.mkdir(mode=0o755)
            (path / "nested").mkdir(mode=0o755)
            (path / "nested" / "source.tbl").write_text("{}", encoding="utf-8")
        cls.addClassCleanup(cls.restore_permissions)
        cls.unreadable.chmod(0o000)
        for path in (cls.blocked, cls.hidden, cls.modules):
            path.chmod(0o000)
        cls.search_denied.chmod(0o400)

        cls.child_options = {}
        expected_uid = os.geteuid()
        expected_gid = os.getegid()
        if expected_uid == 0:
            expected_uid = expected_gid = 65534
            cls.child_options = {"user": 65534, "group": 65534, "extra_groups": ()}
        # A failed privilege drop, ineffective chmod, or inaccessible Python
        # interpreter is a hard setup error. There is no successful skip path.
        probe = cls.run_child([str(Path(sys.executable).resolve()), "-I", "-c",
                               PERMISSION_PROBE, str(cls.unreadable), str(cls.blocked),
                               str(cls.search_denied)])
        if probe.returncode:
            raise RuntimeError("Cannot exercise real permission failures: "
                               + probe.stderr.decode("utf-8", errors="replace"))
        proof = json.loads(probe.stdout)
        if (proof["uid"], proof["gid"]) != (expected_uid, expected_gid):
            raise RuntimeError(f"Permission probe ran as an unexpected identity: {proof}")
        if set(proof["denied"]) != {"file_read", "directory_read", "directory_search"}:
            raise RuntimeError(f"Incomplete permission proof: {proof}")
        print("Permission gate: " + json.dumps({"binary": cls.identity,
                                               "test_copy": str(cls.binary), **proof}),
              flush=True)

    @classmethod
    def restore_permissions(cls):
        cls.unreadable.chmod(0o600)
        for path in (cls.blocked, cls.search_denied, cls.hidden, cls.modules):
            path.chmod(0o700)

    @classmethod
    def run_child(cls, command):
        return subprocess.run(command, cwd=cls.work, capture_output=True,
                              check=False, **cls.child_options)

    def compare_jobs(self, paths, exclude=()):
        results = []
        for jobs in (1, 4):
            command = [str(self.binary), "check", f"--jobs={jobs}", *map(str, paths)]
            for path in exclude:
                command.extend(("--exclude", str(path)))
            results.append(self.run_child(command))
        serial, parallel = results
        self.assertEqual((serial.returncode, serial.stdout, serial.stderr),
                         (parallel.returncode, parallel.stdout, parallel.stderr),
                         "jobs=1 and jobs=4 must have byte-identical complete reports")
        return serial, json.loads(serial.stdout)

    def assert_io_reports(self, result, report, expected_count):
        self.assertEqual(result.returncode, 2, result.stderr)
        failures = [item for item in report["files"] if item["errors"]]
        self.assertEqual(len(failures), expected_count, report)
        for item in failures:
            self.assertEqual(item["scope"], "unknown", item)
            self.assertEqual([error["rule"] for error in item["errors"]], ["io"], item)
        self.assertEqual(result.stderr.decode("utf-8").splitlines(),
                         ["tblgen: " + item["errors"][0]["message"] for item in failures])

    def test_mixed_directory_reports_file_and_discovery_denials(self):
        result, report = self.compare_jobs([self.tree])
        self.assert_io_reports(result, report, 3)
        files = report["files"]
        self.assertEqual(len(files), 5, report)
        self.assertEqual([item["file"] for item in files[:3]],
                         list(map(str, (self.left, self.blocked, self.unreadable))))
        self.assertTrue(Path(files[3]["file"]).is_relative_to(self.search_denied), report)
        self.assertEqual(files[4]["file"], str(self.right))
        self.assertEqual([files[index]["scope"] for index in (0, 4)], ["script", "script"])

    def test_explicit_denied_inputs_are_reported(self):
        result, report = self.compare_jobs([self.unreadable, self.blocked, self.search_denied])
        self.assert_io_reports(result, report, 3)
        self.assertEqual(len(report["files"]), 3, report)
        self.assertEqual([item["file"] for item in report["files"][:2]],
                         [str(self.unreadable), str(self.blocked)])
        self.assertTrue(Path(report["files"][2]["file"]).is_relative_to(self.search_denied))

    def test_exclude_prunes_denied_files_and_explicit_directories(self):
        denied = (self.blocked, self.search_denied, self.unreadable)
        result, report = self.compare_jobs([self.tree, *denied], exclude=denied)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, b"")
        self.assertEqual([item["file"] for item in report["files"]],
                         [str(self.left), str(self.right)])
        self.assertTrue(all(not item["errors"] for item in report["files"]))


if __name__ == "__main__":
    unittest.main(verbosity=2)
