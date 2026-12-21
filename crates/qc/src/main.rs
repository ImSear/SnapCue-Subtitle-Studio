//! Stand-alone, read-only checks. Write one JSON record per file.
use serde_json::{Value, json};
use snapcue_contracts::t;
use snapcue_editor::{parse_ass, parse_sbv, parse_srt, parse_vtt};
use snapcue_qc::{References, Rules, preset, reading::Checks, review_with};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

fn scan(
    path: &Path,
    checks: &Checks,
    rules: &Rules,
    references: &References,
) -> Result<(Value, bool), String> {
    let parse = match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "ass" | "ssa" => parse_ass,
        "srt" => parse_srt,
        "vtt" => parse_vtt,
        "sbv" => parse_sbv,
        _ => return Err(t!("Formato no admitido").to_string()),
    };
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let doc = parse(&text).map_err(|e| e.to_string())?;
    let rows = review_with(&doc, checks, rules, None, references);
    let warnings: Vec<_> = rows
        .iter()
        .map(|r| json!({"row":r.index+1,"issues":r.problems}))
        .collect();
    Ok((
        json!({"file":path.to_string_lossy(),"lines":doc.lines.len(),"warnings":warnings}),
        !rows.is_empty(),
    ))
}

fn run() -> Result<u8, String> {
    let mut args = env::args_os().skip(1).peekable();
    let (mut checks, mut rules) = preset("default").unwrap();
    let mut references = References::default();
    let mut terms = String::new();
    let invalid = || t!("Valor de opción inválido").to_string();
    let mut custom_limits = false;
    while let Some(flag) = args
        .peek()
        .and_then(|s| s.to_str())
        .filter(|s| s.starts_with("--"))
        .map(str::to_string)
    {
        args.next();
        if flag == "--" {
            break;
        }
        if flag == "--version" {
            println!("snapcue-qc {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        if flag == "--help" {
            println!(
                "snapcue-qc [--profile default|readable|compact] [--terms FILE] [--cuts-ms FILE] [--cut-margin-ms N] [--min-gap-ms N] [--max-duration-ms N] [--max-lines N] [--] *.ass *.ssa *.srt *.vtt *.sbv"
            );
            return Ok(0);
        }
        if flag == "--profile" {
            if custom_limits {
                return Err(invalid());
            }
            let name = args.next().ok_or_else(invalid)?;
            (checks, rules) = preset(name.to_str().ok_or_else(invalid)?).ok_or_else(invalid)?;
            continue;
        }
        if flag == "--terms" || flag == "--cuts-ms" {
            let text =
                fs::read_to_string(args.next().ok_or_else(invalid)?).map_err(|e| e.to_string())?;
            if flag == "--terms" {
                terms = text;
            } else {
                references = References::from_cuts_ms(&text)?;
            }
            continue;
        }
        custom_limits = true;
        let number = args
            .next()
            .and_then(|n| n.to_str()?.parse::<u32>().ok())
            .ok_or_else(|| t!("Valor de opción inválido").to_string())?;
        match flag.as_str() {
            "--cut-margin-ms" => rules.cut_margin_ms = number,
            "--min-gap-ms" => rules.min_gap_ms = number,
            "--max-duration-ms" => rules.max_duration_ms = number,
            "--max-lines" if number > 0 => rules.max_lines = number as usize,
            _ => return Err(t!("Valor de opción inválido").to_string()),
        }
    }
    if args.peek().is_none() {
        return Err(t!("Faltan archivos de subtítulos").to_string());
    }
    references.set_terms(
        terms
            .trim_start_matches('\u{feff}')
            .lines()
            .filter(|s| !s.trim_start().starts_with('#')),
    );
    let mut status = 0;
    let mut out = io::stdout().lock();
    for file in args {
        let path = Path::new(&file);
        let record = match scan(path, &checks, &rules, &references) {
            Ok((record, warnings)) => {
                if warnings {
                    status = status.max(1)
                }
                record
            }
            Err(error) => {
                status = 2;
                json!({"file":path.to_string_lossy(),"error":error})
            }
        };
        writeln!(out, "{record}").map_err(|e| e.to_string())?;
    }
    Ok(status)
}

fn main() -> ExitCode {
    ExitCode::from(run().unwrap_or_else(|e| {
        eprintln!("{e}");
        2
    }))
}
