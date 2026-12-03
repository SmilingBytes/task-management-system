use clap::Parser;

fn main() {
    std::process::exit(tms::cli::main(tms::cli::args::Cli::parse()));
}
