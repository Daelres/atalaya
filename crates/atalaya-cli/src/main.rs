use std::env;
use atalaya_core::directory_name;

fn main() {
    let branch = env::args().nth(1);

    match branch {
        Some(name) => println!("{}", directory_name(&name)),
        None => println!("Uso: ata <rama>")
    }
}
