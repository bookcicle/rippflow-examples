use std::io::{self, Read};

fn main() {
    let mut raw = String::new();
    if let Err(err) = io::stdin().read_to_string(&mut raw) {
        eprintln!("failed to read RunnerContext from stdin: {err}");
        std::process::exit(1);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        eprintln!("invalid RunnerContext JSON on stdin");
        std::process::exit(2);
    }

    if trimmed.contains("\"forceError\":true") || trimmed.contains("\"forceError\": true") {
        eprintln!("simulated native handler failure");
        std::process::exit(1);
    }

    if trimmed.contains("\"requireRework\":true") || trimmed.contains("\"requireRework\": true") {
        println!(
            "{{\"status\":\"rework\",\"reason\":\"native_rust_rework_requested\",\"output\":{{\"runtime\":\"rust-native\",\"accepted\":false}}}}"
        );
        return;
    }

    println!(
        "{{\"status\":\"completed\",\"output\":{{\"runtime\":\"rust-native\",\"accepted\":true}}}}"
    );
}
