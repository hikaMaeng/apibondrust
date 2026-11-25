//! `apibond-harness`: real-process acceptance and the comparison benchmark.
//!
//! ```text
//! apibond-harness accept --bin-dir target/release --server <ruvent-server> --stamp <YYYYMMDD_HHMMSS>
//! apibond-harness bench  --bin-dir target/release --server <ruvent-server> --original <apibond> --stamp <...> [--quick]
//! apibond-harness bench-upstream <addr>     (started by `bench`: the original fake upstream)
//! apibond-harness mock <addr> <id>          (the contract fake backend, for manual runs)
//! ```

#![allow(clippy::print_stdout)]

mod accept;
mod bench;
mod configs;
mod procs;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "apibondrust acceptance with real processes, and the comparison benchmark")]
struct Args {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    Accept {
        #[arg(long, default_value = "target/release")]
        bin_dir: PathBuf,
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        stamp: String,
        #[arg(long, default_value = "tests/reports/acceptance")]
        out: PathBuf,
    },
    Bench {
        #[arg(long, default_value = "target/release")]
        bin_dir: PathBuf,
        #[arg(long)]
        server: PathBuf,
        #[arg(long)]
        original: PathBuf,
        #[arg(long)]
        stamp: String,
        #[arg(long, default_value = "tests/reports/performance")]
        out: PathBuf,
        #[arg(long)]
        quick: bool,
    },
    BenchUpstream {
        address: String,
    },
    Mock {
        address: String,
        id: String,
    },
}

#[tokio::main(worker_threads = 8)]
async fn main() {
    match Args::parse().command {
        Cmd::Accept { bin_dir, server, stamp, out } => {
            let bins = accept::Bins { server, gateway: procs::exe(&bin_dir, "apibond-gateway"), worker: procs::exe(&bin_dir, "apibond-worker") };
            let work = std::env::temp_dir().join(format!("apibond-accept-{stamp}"));
            let report = accept::run(bins, work).await;
            accept::write_report(&out, &stamp, &report);
            println!("acceptance: {}/{} passed; report {}", report["passed"], report["total"], out.join(format!("{stamp}.md")).display());
        }
        Cmd::Bench { bin_dir, server, original, stamp, out, quick } => {
            let targets = bench::Targets { original, server, gateway: procs::exe(&bin_dir, "apibond-gateway"), worker: procs::exe(&bin_dir, "apibond-worker") };
            let work = std::env::temp_dir().join(format!("apibond-bench-{stamp}"));
            let report = bench::run(targets, work, quick).await;
            bench::write_report(&out, &stamp, &report);
            println!("bench report {}", out.join(format!("{stamp}-compare.md")).display());
        }
        Cmd::BenchUpstream { address } => {
            let listener = tokio::net::TcpListener::bind(&address).await.expect("bind");
            let _server = apibond_testkit::serve::serve_on(listener, apibond_testkit::bench::router());
            std::future::pending::<()>().await;
        }
        Cmd::Mock { address, id } => {
            let listener = tokio::net::TcpListener::bind(&address).await.expect("bind");
            let mock = apibond_testkit::mock::Mock::new(&id);
            let _server = apibond_testkit::serve::serve_on(listener, mock.router());
            std::future::pending::<()>().await;
        }
    }
}
