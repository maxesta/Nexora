fn main() {
    // иконка и описание для nexora.exe (только при сборке под Windows)
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Nexora");
        res.set(
            "FileDescription",
            "Nexora — локальный сервер PHP + MariaDB + phpMyAdmin",
        );
        if let Err(e) = res.compile() {
            println!("cargo:warning=не удалось встроить иконку: {e}");
        }
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
