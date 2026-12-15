use clap::Parser;
#[derive(Parser)]
#[command(name = "pilsner", version, about = "Pilsner development host")]
struct Cli {}
fn main() {
    Cli::parse();
}
