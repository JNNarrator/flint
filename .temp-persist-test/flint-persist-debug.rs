fn main() {
    let path = std::path::Path::new("/tmp/flint-debug-config/config.toml");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    flint_config::persist::save(path, flint_config::persist::Setting::EditorFontSize(15)).unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    println!("file content:\n{text}");
    let parsed = flint_config::Config::from_toml(&text).expect("parse");
    println!("editor_font_size = {}", parsed.editor_font_size);
}
