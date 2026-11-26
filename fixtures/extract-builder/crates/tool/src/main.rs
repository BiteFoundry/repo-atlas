fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Err(e) = tool::cli::run(&args) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
