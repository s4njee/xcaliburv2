//! Print what Recent would show: `cargo run -p xx-desktop --example recent`.

fn main() {
    let data = xx_desktop::xdg::data_home();
    let all = xx_desktop::recent::all(&data, None);
    let files = xx_desktop::recent::files(&all, 50);
    let folders = xx_desktop::recent::folders(&all, &xx_desktop::xdg::home(), 50);
    println!(
        "{} recorded, {} recent files, {} recent folders",
        all.len(),
        files.len(),
        folders.len()
    );
}
