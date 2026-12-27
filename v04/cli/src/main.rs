//! `auction-cli`.
#![forbid(unsafe_code)]

use std::{
    cell::RefCell,
    io::{stderr, stdout},
    process::ExitCode,
    thread::sleep,
};

use auction_cli::{
    args::Cli,
    module::Logosctl,
    run::{Session, run},
};
use clap::Parser as _;

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _unprinted = err.print();
            // clap would use 2, which here means that the chain is not the expected one.
            return ExitCode::from(u8::from(err.use_stderr()));
        }
    };
    let module = Logosctl {
        binary: cli.logosctl.clone(),
        session: cli.session.clone(),
        turn: RefCell::default(),
    };
    let mut session = Session {
        module: &module,
        password: std::env::var("LEE_WALLET_PASSWORD").unwrap_or_default(),
        json: cli.json,
        out: &mut stdout().lock(),
        err: &mut stderr().lock(),
        sleep,
    };
    match run(&cli, &mut session) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}
