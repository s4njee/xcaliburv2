//! Out-of-process thumbnail generator (plan §6.3). The UI starts one per file so a decoder
//! crash or a hostile file never touches the UI process. See `xx_thumb::helper`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(xx_thumb::helper::main(&args));
}
