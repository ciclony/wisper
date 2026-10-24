//! Linux: inserção pelo portal RemoteDesktop (o mesmo do acesso remoto), que funciona no
//! Wayland e no X11. Na primeira vez o sistema pede permissão para "controlar o teclado";
//! a autorização fica salva (token) para as próximas.
//!
//! Colar: o texto vai para a área de transferência e o portal envia Ctrl+V; depois o
//! conteúdo anterior volta. Digitar: o portal envia cada caractere como símbolo de tecla.

use std::time::Duration;

use anyhow::{Context as _, anyhow};
use ashpd::desktop::remote_desktop::{
    DeviceType, KeyState, NotifyKeyboardKeysymOptions, RemoteDesktop, SelectDevicesOptions, StartOptions,
};
use ashpd::desktop::{CreateSessionOptions, PersistMode, Session};
use parking_lot::Mutex;

use crate::linux::rt;

/// Símbolos de tecla (xkbcommon-keysyms.h).
const CONTROL_L: i32 = 0xffe3;
const SHIFT_L: i32 = 0xffe1;
const RETURN: i32 = 0xff0d;

struct Keyboard {
    proxy: RemoteDesktop,
    session: Session<RemoteDesktop>,
}

/// Sessão aberta uma vez e reaproveitada (cada sessão nova poderia pedir permissão de novo).
static KEYBOARD: tokio::sync::Mutex<Option<Keyboard>> = tokio::sync::Mutex::const_new(None);
/// A área de transferência precisa de um dono vivo para servir o texto aos outros apps.
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

fn token_path() -> std::path::PathBuf {
    crate::settings::data_dir().join("remote-desktop-token")
}

async fn open_keyboard() -> anyhow::Result<Keyboard> {
    let proxy = RemoteDesktop::new().await.context("o sistema não oferece o portal RemoteDesktop")?;
    let session = proxy.create_session(CreateSessionOptions::default()).await?;
    let token = std::fs::read_to_string(token_path()).ok();
    proxy
        .select_devices(
            &session,
            SelectDevicesOptions::default()
                .set_devices(ashpd::enumflags2::BitFlags::from(DeviceType::Keyboard))
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(token.as_deref()),
        )
        .await?
        .response()?;
    let selected = proxy.start(&session, None, StartOptions::default()).await?.response().context("permissão para controlar o teclado negada")?;
    if let Some(t) = selected.restore_token() {
        let _ = std::fs::write(token_path(), t);
    }
    Ok(Keyboard { proxy, session })
}

/// Envia os símbolos de tecla (cada um pressionado e solto; `held` fica pressionado durante todos).
fn keys(held: Option<i32>, syms: &[i32]) -> anyhow::Result<()> {
    rt().block_on(async {
        let mut guard = KEYBOARD.lock().await;
        if guard.is_none() {
            *guard = Some(open_keyboard().await?);
        }
        let k = guard.as_ref().unwrap();
        let send = |sym: i32, state: KeyState| k.proxy.notify_keyboard_keysym(&k.session, sym, state, NotifyKeyboardKeysymOptions::default());
        let result: anyhow::Result<()> = async {
            if let Some(h) = held {
                send(h, KeyState::Pressed).await?;
            }
            for &s in syms {
                send(s, KeyState::Pressed).await?;
                send(s, KeyState::Released).await?;
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            if let Some(h) = held {
                send(h, KeyState::Released).await?;
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            // A sessão pode ter sido encerrada pelo sistema: abre outra na próxima vez.
            *guard = None;
        }
        result
    })
}

fn with_clipboard<T>(f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>) -> anyhow::Result<T> {
    let mut c = CLIPBOARD.lock();
    if c.is_none() {
        *c = Some(arboard::Clipboard::new().context("área de transferência indisponível")?);
    }
    f(c.as_mut().unwrap()).map_err(|e| anyhow!("área de transferência: {e}"))
}

pub fn set_text(text: &str) -> anyhow::Result<()> {
    with_clipboard(|c| c.set_text(text))
}

pub fn get_text() -> Option<String> {
    with_clipboard(|c| c.get_text()).ok()
}

pub fn paste(text: &str) -> anyhow::Result<()> {
    let before = get_text();
    set_text(text)?;
    std::thread::sleep(Duration::from_millis(30));
    keys(Some(CONTROL_L), &['v' as i32]).context("o texto ficou na área de transferência; cole com Ctrl+V")?;
    // Dá tempo para o app de destino ler a área de transferência antes de restaurar.
    std::thread::sleep(Duration::from_millis(350));
    if let Some(b) = before {
        let _ = set_text(&b);
    }
    Ok(())
}

pub fn type_text(text: &str) -> anyhow::Result<()> {
    for line in text.split('\n').enumerate() {
        if line.0 > 0 {
            // Shift+Enter: quebra linha sem "enviar" em apps de chat.
            keys(Some(SHIFT_L), &[RETURN])?;
        }
        let syms: Vec<i32> = line.1.chars().filter(|c| *c != '\r').map(keysym).collect();
        keys(None, &syms)?;
    }
    Ok(())
}

/// Símbolo de tecla de um caractere: Latin-1 direto, o resto pelo código Unicode.
fn keysym(c: char) -> i32 {
    match c as u32 {
        n @ (0x20..=0x7e | 0xa0..=0xff) => n as i32,
        n => (0x0100_0000 + n) as i32,
    }
}

/// Texto selecionado: a seleção primária do X11/Wayland (o que está marcado agora).
pub fn copy_selection() -> Option<String> {
    use arboard::{GetExtLinux, LinuxClipboardKind};
    with_clipboard(|c| c.get().clipboard(LinuxClipboardKind::Primary).text()).ok().filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn keysyms() {
        assert_eq!(super::keysym('a'), 0x61);
        assert_eq!(super::keysym('ç'), 0xe7);
        assert_eq!(super::keysym('ã'), 0xe3);
        assert_eq!(super::keysym('€'), 0x0100_20ac);
    }
}
