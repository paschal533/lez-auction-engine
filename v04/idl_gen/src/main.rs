//! `cargo run -p idl_gen` writes `v04/idl/auction_engine-idl.json`; `-- --check` only compares.
#![forbid(unsafe_code)]

use std::process::ExitCode;

fn run(check: bool) -> Result<String, String> {
    let path = idl_gen::committed_path();
    let json = idl_gen::to_json(&idl_gen::generate(&idl_gen::v04_dir())?)?;
    if check {
        // Compared without carriage returns, which a Windows checkout may add.
        let committed = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        if committed.replace('\r', "") != json {
            return Err(
                "the committed IDL differs from the sources; run `cargo run -p idl_gen`".to_owned(),
            );
        }
        return Ok("the committed IDL matches the sources".to_owned());
    }
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok("wrote idl/auction_engine-idl.json".to_owned())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let check = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => false,
        ["--check"] => true,
        _ => {
            eprintln!("usage: idl_gen [--check]");
            return ExitCode::from(2);
        }
    };
    match run(check) {
        Ok(done) => {
            println!("idl_gen: {done}");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("idl_gen: {reason}");
            ExitCode::FAILURE
        }
    }
}
