use std::path::PathBuf;
use std::process;
use std::time::Duration;

use order_service_slime_server::{bench, OrderServer, ServiceConfig};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--bench") {
        bench::run_bench();
        return;
    }
    let Some(data_dir) = args.first() else {
        eprintln!("usage: order_service_slime_server <data_dir> [port] | --bench");
        process::exit(2);
    };
    let port: u16 = match args.get(1) {
        Some(raw) => match raw.parse::<u16>() {
            Ok(p) => p,
            Err(_) => {
                eprintln!("invalid port: {raw}");
                process::exit(2);
            }
        },
        None => 8080,
    };

    let server = match OrderServer::start(&PathBuf::from(data_dir), port, ServiceConfig::default()) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("failed to start order_service: {err}");
            process::exit(1);
        }
    };
    println!("order_service listening on http://{}", server.addr());
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}
