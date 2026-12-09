//! Standalone plugin scanner. The protocol is shared with the desktop binary.

fn main() {
    std::process::exit(moiren_plugins::scanner::run(std::env::args_os().skip(1)));
}
