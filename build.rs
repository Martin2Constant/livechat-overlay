fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Icône et description affichées par l’Explorateur et la barre des tâches.
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("ProductName", "Livechat Overlay")
            .set("FileDescription", "Livechat Overlay")
            .compile()
            .expect("Ressources Windows");
    }
}
