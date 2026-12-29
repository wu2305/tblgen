#!/usr/bin/env python3
"""Run every offline author gate against one explicitly selected built binary.

Usage: TBLGEN=/absolute/path/to/tblgen python3 scripts/check_author.py
Install the pinned validation dependency from requirements-ci.txt first.
"""

import os
import subprocess
import sys

from author_test_support import ROOT, report_compiler, resolve_binary


GATES = (
    "test_author_rows.py",
    "test_author_relations.py",
    "test_author_unpivot_rows.py",
    "test_author_preview_results.py",
    "test_author_row_oracle.py",
    "test_author_output_refresh.py",
    "test_author_global_aggregate.py",
    "test_save_consistency.py",
    "test_save_evidence.py",
    "test_union_semantics.py",
    "test_new_join_refresh.py",
    "test_author_schema.py",
    "test_check_permissions.py",
    "test_hotel_preview_results.py",
)


def main():
    if sys.flags.optimize:
        raise SystemExit("Offline gates require Python assertions; remove -O/PYTHONOPTIMIZE")
    try:
        # The aggregate gate never uses the development cargo-run fallback.
        # Resolve once so every subprocess gets the exact same absolute binary.
        os.environ["TBLGEN"] = resolve_binary(os.environ.get("TBLGEN"))
    except (OSError, ValueError) as error:
        raise SystemExit(f"Offline gates require an executable TBLGEN: {error}") from error
    report_compiler()
    failures = []
    for gate in GATES:
        print(f"\n=== Offline gate: {gate} ===", flush=True)
        result = subprocess.run([sys.executable, "-B", str(ROOT / "scripts" / gate)],
                                cwd=ROOT, check=False)
        if result.returncode:
            failures.append(f"{gate} (exit {result.returncode})")
    if failures:
        print("Offline gates failed: " + ", ".join(failures), file=sys.stderr)
        return 1
    print(f"All {len(GATES)} offline gates passed", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
