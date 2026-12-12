use anyhow::{Context, Ok, bail};
use moiren_app::{AppConfig, OfflineApp};
use moiren_plugins::scanner;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|arg| arg == scanner::HOST_MODE_ARG).is_some() {
        std::process::exit(scanner::run(args));
    }

    moiren_app::scanner::use_current_executable();
    if let Err(error) = moiren_project::logging::initialize() {
        eprintln!("Moiren file logging unavailable: {error}");
    } else if let Some(path) = moiren_project::logging::log_path() {
        log::info!(target: "moiren::app", "file logging initialized: {}", path.display());
    }
    let result = run();
    if let Err(error) = &result {
        log::error!(target: "moiren::app", "application exited with an error: {error:#}");
    }
    result
}

fn run() -> anyhow::Result<()> {
    let mut config = AppConfig::default();
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "Moiren\nUsage: moiren-app [--gain 0..16]\nStarts the GUI; --gain runs the offline software IO demo."
                );
                return Ok(());
            }
            "--gain" => {
                config.initial_gain = args
                    .next()
                    .context("--gain requires a value")?
                    .parse()
                    .context("invalid --gain value")?;
            }
            _ => bail!("unknown argument: {arg}; use --help"),
        }
    }
    if std::env::args().any(|arg| arg == "--gain") {
        let mut app = OfflineApp::new(config).context("preparing the offline application")?;
        let input = [0.25, -0.5, 0.5, -0.25, 1.0, -1.0, 0.0, 0.0];
        let mut output = [0.0; 8];
        let report = app.process_interleaved(&input, &mut output)?;
        println!("processed: {report:?}\noutput: {output:?}");
        app.stop();
        return Ok(());
    }
    moiren_app::ui::run()
}
