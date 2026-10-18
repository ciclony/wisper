//! Instalação por usuário, sem pedir administrador (como Discord e Slack fazem):
//! - `Wisper-Setup.exe` (qualquer nome com "setup") copia a si mesmo para
//!   `%LOCALAPPDATA%\Programs\Wisper\wisper.exe`, cria o atalho no menu Iniciar, registra a
//!   desinstalação em "Aplicativos instalados" e abre o app. Rodar de novo atualiza;
//! - `wisper.exe --install` faz o mesmo sem abrir o app;
//! - `wisper.exe --uninstall [--quiet]` desfaz tudo (é o que "Desinstalar" do Windows chama).

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegDeleteTreeW, RegSetValueExW,
};
use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IDCANCEL, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_YESNOCANCEL, MessageBoxW,
    PostMessageW,
};
use windows::core::{HSTRING, PCWSTR, w};

/// Pedido para a instância aberta fechar (atualização ou desinstalação).
pub const WM_QUIT_REQUEST: u32 = 0x8000 + 2; // WM_APP + 2
pub const INSTANCE_MUTEX: PCWSTR = w!("Local\\WisperDictationApp");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Onde a instalação mexe. Os testes usam uma pasta e uma chave próprias.
pub struct Layout {
    pub dir: PathBuf,
    pub shortcut: PathBuf,
    /// Subchave em `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall`.
    pub uninstall_key: String,
}

impl Layout {
    pub fn user() -> Self {
        // Testes do instalador de verdade sem tocar na instalação real.
        if let Some(root) = std::env::var_os("WISPER_INSTALL_TEST_ROOT").map(PathBuf::from) {
            return Self {
                dir: root.join("Programs").join("Wisper"),
                shortcut: root.join("Start Menu").join("Wisper.lnk"),
                uninstall_key: "WisperTest".into(),
            };
        }
        let local = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
        let programs = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Microsoft\\Windows\\Start Menu\\Programs");
        Self {
            dir: local.join("Programs").join("Wisper"),
            shortcut: programs.join("Wisper.lnk"),
            uninstall_key: "Wisper".into(),
        }
    }

    pub fn exe(&self) -> PathBuf {
        self.dir.join("wisper.exe")
    }

    /// A instalação real (os testes não mexem no "Iniciar com o Windows").
    fn is_user(&self) -> bool {
        self.uninstall_key == "Wisper"
    }

    fn reg_path(&self) -> String {
        format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{}", self.uninstall_key)
    }
}

/// O executável atual é o instalador?
pub fn is_setup_exe() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .is_some_and(|s| s.contains("setup"))
}

/// Remove o executável antigo que uma atualização deixou de lado.
pub fn cleanup_old() {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let _ = std::fs::remove_file(dir.join("wisper.old.exe"));
    }
}

/// Copia o executável atual e registra o app. Devolve o caminho instalado.
pub fn install(layout: &Layout) -> anyhow::Result<PathBuf> {
    let source = std::env::current_exe().context("caminho do instalador")?;
    std::fs::create_dir_all(&layout.dir).with_context(|| format!("criar {}", layout.dir.display()))?;
    let target = layout.exe();
    if !same_file(&source, &target)
        && let Err(e) = std::fs::copy(&source, &target)
    {
        // Executável em uso: o Windows deixa renomear e pôr o novo no lugar.
        let old = layout.dir.join("wisper.old.exe");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&target, &old).with_context(|| format!("o Wisper instalado está em uso ({e})"))?;
        std::fs::copy(&source, &target).with_context(|| format!("copiar para {}", target.display()))?;
    }
    create_shortcut(&layout.shortcut, &target).context("atalho no menu Iniciar")?;
    register_uninstall(layout, &target).context("registro em Aplicativos instalados")?;
    // "Iniciar com o Windows" passa a apontar para a cópia instalada.
    if layout.is_user() && crate::settings::Settings::load().autostart {
        crate::autostart::set_path(Some(&target));
    }
    log::info!("Wisper {} instalado em {}", env!("CARGO_PKG_VERSION"), target.display());
    Ok(target)
}

/// Desfaz a instalação. `remove_data` apaga também configurações, histórico e modelos.
pub fn uninstall(layout: &Layout, remove_data: bool) -> anyhow::Result<()> {
    if layout.is_user() {
        crate::autostart::set_path(None);
    }
    let _ = std::fs::remove_file(&layout.shortcut);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(layout.reg_path()));
    }
    let mut dirs = vec![layout.dir.clone()];
    if remove_data {
        dirs.push(crate::settings::data_dir());
        if let Some(local) = dirs::data_local_dir() {
            dirs.push(local.join("Wisper"));
        }
    }
    let running_from_dir = std::env::current_exe().is_ok_and(|e| e.starts_with(&layout.dir));
    for dir in dirs.iter().filter(|d| d.exists()) {
        if running_from_dir && dir == &layout.dir {
            // O próprio executável não se apaga enquanto roda: o cmd apaga logo depois.
            let script = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display());
            std::process::Command::new("cmd")
                .args(["/d", "/c"])
                .raw_arg(script)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .context("agendar a remoção da pasta")?;
        } else {
            std::fs::remove_dir_all(dir).with_context(|| format!("remover {}", dir.display()))?;
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn create_shortcut(lnk: &Path, target: &Path) -> anyhow::Result<()> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::Interface;
    if let Some(dir) = lnk.parent() {
        std::fs::create_dir_all(dir)?;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        link.SetDescription(w!("Wisper — ditado com IA"))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)?;
    }
    Ok(())
}

fn register_uninstall(layout: &Layout, exe: &Path) -> anyhow::Result<()> {
    let size_kb = std::fs::metadata(exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    let quoted = format!("\"{}\"", exe.display());
    let strings = [
        ("DisplayName", "Wisper".to_string()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
        ("Publisher", "Wisper".to_string()),
        ("DisplayIcon", format!("{},0", exe.display())),
        ("InstallLocation", layout.dir.display().to_string()),
        ("UninstallString", format!("{quoted} --uninstall")),
        ("QuietUninstallString", format!("{quoted} --uninstall --quiet")),
        ("InstallDate", chrono::Local::now().format("%Y%m%d").to_string()),
    ];
    let dwords = [("NoModify", 1u32), ("NoRepair", 1), ("EstimatedSize", size_kb)];
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(layout.reg_path()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let mut result = Ok(());
        for (name, value) in strings {
            let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            result = result.and(RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes)).ok());
        }
        for (name, value) in dwords {
            result = result.and(RegSetValueExW(key, &HSTRING::from(name), None, REG_DWORD, Some(&value.to_le_bytes())).ok());
        }
        let _ = RegCloseKey(key);
        result?;
    }
    Ok(())
}

/// Há um Wisper aberto?
fn instance_running() -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, INSTANCE_MUTEX) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// Pede para o Wisper aberto fechar e espera até `timeout`. `false` se continuou aberto.
fn close_running_instance(timeout: Duration) -> bool {
    if !instance_running() || !Layout::user().is_user() {
        return true;
    }
    unsafe {
        if let Ok(h) = FindWindowW(w!("WisperOverlay"), None) {
            let _ = PostMessageW(Some(h), WM_QUIT_REQUEST, WPARAM(0), LPARAM(0));
        }
    }
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if !instance_running() {
            // O processo libera o mutex um pouco antes de terminar de sair.
            std::thread::sleep(Duration::from_millis(300));
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn message(text: &str, style: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) -> i32 {
    unsafe { MessageBoxW(None::<HWND>, &HSTRING::from(text), w!("Wisper"), style).0 }
}

/// `Wisper-Setup.exe`: instala (ou atualiza) e abre o app.
pub fn run_setup() -> i32 {
    if !close_running_instance(Duration::from_secs(8)) {
        message(
            "O Wisper está aberto e não fechou sozinho. Feche-o pelo ícone na bandeja (Sair) e rode o instalador de novo.",
            MB_ICONERROR,
        );
        return 1;
    }
    match install(&Layout::user()) {
        Ok(_) if !Layout::user().is_user() => 0,
        Ok(exe) => {
            if let Err(e) = std::process::Command::new(&exe).spawn() {
                message(&format!("O Wisper foi instalado, mas não abriu: {e}"), MB_ICONERROR);
                return 1;
            }
            0
        }
        Err(e) => {
            message(&format!("Não foi possível instalar o Wisper: {e:#}"), MB_ICONERROR);
            1
        }
    }
}

/// `--install`: instala sem abrir o app (para scripts).
pub fn run_install() -> i32 {
    if !close_running_instance(Duration::from_secs(8)) {
        eprintln!("feche o Wisper antes de instalar");
        return 1;
    }
    match install(&Layout::user()) {
        Ok(exe) => {
            println!("instalado em {}", exe.display());
            0
        }
        Err(e) => {
            eprintln!("falha ao instalar: {e:#}");
            1
        }
    }
}

/// `--uninstall [--quiet]`, chamado por "Aplicativos instalados".
pub fn run_uninstall(quiet: bool) -> i32 {
    let remove_data = if quiet {
        false
    } else {
        let answer = message(
            "Desinstalar o Wisper?\n\nApagar também as configurações, o histórico e os modelos baixados?\n\nSim: apaga tudo · Não: mantém para uma reinstalação · Cancelar: não desinstala",
            MB_YESNOCANCEL | MB_ICONQUESTION,
        );
        if answer == IDCANCEL.0 {
            return 0;
        }
        answer == IDYES.0
    };
    if !close_running_instance(Duration::from_secs(8)) {
        if !quiet {
            message("Feche o Wisper pelo ícone na bandeja (Sair) e tente de novo.", MB_ICONERROR);
        }
        return 1;
    }
    match uninstall(&Layout::user(), remove_data) {
        Ok(()) => {
            if !quiet {
                message("O Wisper foi desinstalado.", MB_ICONINFORMATION);
            }
            0
        }
        Err(e) => {
            if !quiet {
                message(&format!("Não foi possível desinstalar por completo: {e:#}"), MB_ICONERROR);
            }
            1
        }
    }
}

/// Instalação e desinstalação numa pasta e chave de teste (não mexe na instalação real).
pub fn selftest() -> anyhow::Result<String> {
    let root = std::env::temp_dir().join(format!("wisper-install-test-{}", std::process::id()));
    let layout = Layout {
        dir: root.join("Programs").join("Wisper"),
        shortcut: root.join("Start Menu").join("Wisper.lnk"),
        uninstall_key: format!("WisperTest-{}", std::process::id()),
    };
    let exe = install(&layout)?;
    if !exe.exists() || !layout.shortcut.exists() {
        bail!("arquivos não criados");
    }
    let reg = read_reg_string(&layout.reg_path(), "UninstallString")?;
    if !reg.contains("--uninstall") || !reg.contains(&exe.display().to_string()) {
        bail!("UninstallString inesperado: {reg}");
    }
    // Segunda instalação por cima (atualização).
    install(&layout)?;
    uninstall(&layout, false)?;
    let leftovers = layout.dir.exists() || layout.shortcut.exists() || read_reg_string(&layout.reg_path(), "DisplayName").is_ok();
    let _ = std::fs::remove_dir_all(&root);
    if leftovers {
        bail!("a desinstalação deixou arquivos ou registro");
    }
    Ok(format!("instalou, atualizou e desinstalou em {}", root.display()))
}

fn read_reg_string(path: &str, name: &str) -> anyhow::Result<String> {
    use windows::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
        .ok()?;
    }
    let n = (len as usize / 2).saturating_sub(1);
    Ok(String::from_utf16_lossy(&buf[..n]))
}
