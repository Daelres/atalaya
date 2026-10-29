use atalaya_core::directory_name;
use std::env;

fn main() {
    let args_1 = env::args().nth(1);

    let args_2 = env::args().nth(2);

    fn args_invoker(args_1: Option<String>, args_2: Option<String>) {

        fn new_arg_wrong_used () {
            println!("For arg 'new' you should write your branch name",);
            std::process::exit(1)
        }

        if args_1 == Some("new".to_string()) {
            match args_2 {
                Some(name) => println!("{}", directory_name(&name)),
                None => new_arg_wrong_used()
            }
        } else if args_1 == Some("list".to_string()) {
            println!("list: not implemented yet")
        } else if args_1 == None {
            println!(
                "For ata you could use nexts args:\n\
                - new <branch>\n\
                - list"
            );
        } else {
            println!("Unknown arg");
            std::process::exit(1)
        }
    }

    args_invoker(args_1, args_2)
}
