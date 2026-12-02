use super::*;

pub(super) fn run(args: &[String]) -> ExitCode {
    let Some((mode, args)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if mode == "schema" && args.is_empty() {
        return match write_out(None, &tblgen::author::schema::document()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(2)
            }
        };
    }
    if !matches!(mode.as_str(), "resolve" | "spec" | "gen" | "explain") {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let mut rest = vec![];
    let mut anchor = None;
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == "--model-path" {
            let Some(path) = iter.next() else {
                eprintln!("--model-path requires a path");
                return ExitCode::from(2);
            };
            if anchor.replace(path.as_str()).is_some() {
                eprintln!("duplicate --model-path");
                return ExitCode::from(2);
            }
        } else {
            rest.push(a.clone())
        }
    }
    let (files, out) = match parse_io_args(&rest) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let [file] = files.as_slice() else {
        eprintln!("expected one author document");
        return ExitCode::from(2);
    };
    let doc = match read_json(file) {
        Ok(v) => v,
        Err((e, c)) => {
            eprintln!("{e}");
            return ExitCode::from(c as u8);
        }
    };
    let fail = |d: Diag| {
        let mut v = d.to_json();
        v["file"] = json!(file);
        eprintln!("{v}");
        ExitCode::from(1)
    };
    let model = anchor
        .or(if mode == "gen" { out.as_deref() } else { None })
        .unwrap_or(file);
    if let ("gen", Some(anchor), Some(destination)) = (mode.as_str(), anchor, out.as_deref()) {
        if let Err(d) =
            tblgen::author::verify_destination(&doc, Path::new(anchor), Path::new(destination))
        {
            return fail(d);
        }
    }
    let snap = match tblgen::author::resolve(&doc, Path::new(model)) {
        Ok(s) => s,
        Err(d) => return fail(d),
    };
    let catalog = match tblgen::author::resolve_catalog(&doc, Path::new(file)) {
        Ok(v) => v,
        Err(d) => return fail(d),
    };
    let value = if mode == "resolve" {
        snap.manifest()
    } else {
        let compiled = match tblgen::author::compile_with_catalog(&doc, &snap, &catalog) {
            Ok(v) => v,
            Err(d) => return fail(d),
        };
        for d in compiled.diagnostics {
            let _ = fail(d);
        }
        match mode.as_str() {
            "spec" => compiled.spec,
            "gen" => compiled.wire,
            _ => compiled.explain,
        }
    };
    match write_out(out.as_deref(), &value) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
