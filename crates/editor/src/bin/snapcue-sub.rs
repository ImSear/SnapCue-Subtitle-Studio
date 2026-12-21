//! UTF-8 batch bridge for callers without a Rust runtime. One result per input.
use serde_json::{Value, json};
use snapcue_contracts::t;
use snapcue_editor::{
    Recovered, ass_file_bytes, ass_precision, parse_ass, parse_sbv, parse_srt, parse_vtt,
    recover_ass, recover_srt, styled_srt, write_ass,
};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Default)]
struct Options {
    recover: bool,
    allow_loss: bool,
    document: bool,
    out: Option<PathBuf>,
    to: Option<String>,
}

fn process(path: &Path, opt: &Options) -> Result<(Value, u8), String> {
    let format = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let input = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let recovered = match (format.as_str(), opt.recover) {
        ("ass" | "ssa", true) => recover_ass(&input),
        ("srt", true) => recover_srt(&input),
        (fmt, false) => {
            let parse = match fmt {
                "ass" | "ssa" => parse_ass,
                "srt" => parse_srt,
                "vtt" => parse_vtt,
                "sbv" => parse_sbv,
                _ => return Err(t!("Formato no admitido").to_string()),
            };
            Recovered {
                document: parse(&input).map_err(|e| e.to_string())?,
                notices: vec![],
            }
        }
        _ => return Err(t!("Formato no admitido").to_string()),
    };
    let doc = recovered.document;
    if doc.lines.is_empty() {
        return Err(t!("No hay diálogos ni bloques recuperables.").to_string());
    }
    let mut result = json!({"file":path,"rows":doc.lines.len(),"notices":recovered.notices});
    let mut status = u8::from(!recovered.notices.is_empty());
    if opt.document {
        result["document"] = json!(doc);
    }
    if let (Some(to), Some(out)) = (&opt.to, &opt.out) {
        let (data, mut losses) = if to == "srt" {
            let (text, losses) = styled_srt(&doc);
            if text.trim().is_empty() {
                return Err(t!("No hay diálogos para exportar.").to_string());
            }
            (text.into_bytes(), losses)
        } else {
            (ass_file_bytes(&write_ass(&doc, false)), ass_precision(&doc))
        };
        if to == "srt"
            && matches!(format.as_str(), "ass" | "ssa")
            && doc
                .sections
                .iter()
                .any(|s| !s.name.eq_ignore_ascii_case("events"))
        {
            result["section_loss"] = json!(true);
        }
        if !losses.is_empty() || result["section_loss"] == true {
            status = 1;
            result["losses"] = json!(std::mem::take(&mut losses));
            if !opt.allow_loss {
                result["error"] = json!("loss_requires_approval");
                return Ok((result, 2));
            }
        }
        let mut name = path.file_stem().unwrap_or_default().to_owned();
        if opt.recover {
            name.push(".recovered");
        }
        name.push(format!(".{to}"));
        let dest = out.join(name);
        fs::create_dir_all(out).map_err(|e| e.to_string())?;
        let mut file = fs::File::create_new(&dest).map_err(|e| e.to_string())?;
        if let Err(e) = file.write_all(&data).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&dest);
            return Err(e.to_string());
        }
        result["output"] = json!(dest);
    }
    Ok((result, status))
}
fn run() -> Result<u8, String> {
    let mut args = env::args_os().skip(1).peekable();
    let mut opt = Options::default();
    let invalid = || t!("Valor de opción inválido").to_string();
    while let Some(flag) = args
        .peek()
        .and_then(|s| s.to_str())
        .filter(|s| s.starts_with("--"))
        .map(str::to_owned)
    {
        args.next();
        match flag.as_str() {
            "--" => break,
            "--version" => {
                println!("snapcue-sub {}", env!("CARGO_PKG_VERSION"));
                return Ok(0);
            }
            "--help" => {
                println!(
                    "snapcue-sub [--recover] [--document] [--to ass|srt --out-dir DIR [--allow-loss]] [--] FILE ..."
                );
                return Ok(0);
            }
            "--recover" => opt.recover = true,
            "--document" => opt.document = true,
            "--allow-loss" => opt.allow_loss = true,
            "--out-dir" => opt.out = Some(args.next().ok_or_else(invalid)?.into()),
            "--to" => {
                let to = args.next().ok_or_else(invalid)?;
                if to != "ass" && to != "srt" {
                    return Err(invalid());
                }
                opt.to = Some(to.to_string_lossy().into_owned());
            }
            _ => return Err(invalid()),
        }
    }
    if opt.to.is_some() != opt.out.is_some() || opt.allow_loss && opt.to.is_none() {
        return Err(invalid());
    }
    if args.peek().is_none() {
        return Err(t!("Faltan archivos de subtítulos").to_string());
    }
    let mut stdout = io::stdout().lock();
    let mut status = 0;
    for input in args {
        let (record, code) = process(Path::new(&input), &opt)
            .unwrap_or_else(|e| (json!({"file":input.to_string_lossy(),"error":e}), 2));
        writeln!(stdout, "{record}").map_err(|e| e.to_string())?;
        status = status.max(code);
    }
    Ok(status)
}
fn main() -> ExitCode {
    ExitCode::from(run().unwrap_or_else(|e| {
        eprintln!("{e}");
        2
    }))
}
