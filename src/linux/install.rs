//! Linux: a instalação e as atualizações ficam com o Flatpak.

pub fn is_setup_exe() -> bool {
    false
}

pub fn cleanup_old() {}

pub fn run_setup() -> i32 {
    0
}

pub fn run_install() -> i32 {
    eprintln!("No Linux o Wisper é instalado pelo Flatpak.");
    1
}

pub fn run_uninstall(_quiet: bool) -> i32 {
    eprintln!("No Linux, desinstale com: flatpak uninstall io.github.ciclony.Wisper");
    1
}

pub fn selftest() -> anyhow::Result<String> {
    anyhow::bail!("não se aplica no Linux (instalação pelo Flatpak)")
}
