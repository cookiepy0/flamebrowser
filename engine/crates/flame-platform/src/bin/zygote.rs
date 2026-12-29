//! Binário do zygote (single-thread). Uso: `flame-zygote <socket>`.

fn main() {
    let socket = match flame_platform::zygote::parse_socket_arg() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = flame_platform::zygote::serve(&socket) {
        eprintln!("flame-zygote: {e}");
        std::process::exit(1);
    }
}
