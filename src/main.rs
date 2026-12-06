use clap::Parser;

fn main() {
    banai::config::migrate_from_tms();
    std::process::exit(banai::cli::main(banai::cli::args::Cli::parse()));
}
