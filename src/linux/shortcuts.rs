//! Linux: atalhos globais pelo portal GlobalShortcuts (KDE, GNOME 48+, Hyprland...).
//! O Wisper sugere as teclas; o sistema confirma com o usuário na primeira vez e é onde
//! elas se alteram depois. O portal avisa quando a combinação é pressionada e solta, então
//! segurar para falar continua funcionando. Esc para cancelar e Espaço para travar não
//! existem aqui (o portal não captura teclas avulsas).

use crossbeam_channel::Sender;
use futures_util::StreamExt;
use parking_lot::Mutex;

use super::{HotkeyEvent, vk};

/// Combinações confirmadas pelo sistema (id, descrição legível), ou o erro do portal.
static BOUND: Mutex<Option<Result<Vec<(String, String)>, String>>> = Mutex::new(None);

/// Atalho em uso para "dictate", "command" ou "meeting", como o sistema o descreve.
pub fn bound(id: &str) -> Option<String> {
    match &*BOUND.lock() {
        Some(Ok(list)) => list.iter().find(|(i, _)| i == id).map(|(_, d)| d.clone()),
        _ => None,
    }
}

/// Erro do portal, se os atalhos globais não estiverem disponíveis.
pub fn error() -> Option<String> {
    match &*BOUND.lock() {
        Some(Err(e)) => Some(e.clone()),
        _ => None,
    }
}

/// Combinação no formato da especificação "shortcuts" do XDG ("CTRL+LOGO+space").
/// Combinações só de modificadores não existem lá: ganham a tecla `fallback`.
pub fn trigger(keys: &[u32], fallback: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut key = None;
    for &k in keys {
        match k {
            vk::CONTROL | vk::LCONTROL | vk::RCONTROL => parts.push("CTRL".into()),
            vk::SHIFT | vk::LSHIFT | vk::RSHIFT => parts.push("SHIFT".into()),
            vk::ALT | vk::LALT | vk::RALT => parts.push("ALT".into()),
            vk::WIN | vk::RWIN => parts.push("LOGO".into()),
            vk::SPACE => key = Some("space".to_string()),
            0x70..=0x87 => key = Some(format!("F{}", k - 0x6F)),
            0x30..=0x39 | 0x41..=0x5A => key = Some(char::from_u32(k).unwrap_or(' ').to_ascii_lowercase().to_string()),
            _ => {}
        }
    }
    parts.dedup();
    parts.push(key.unwrap_or_else(|| fallback.into()));
    parts.join("+")
}

pub fn start(tx: Sender<HotkeyEvent>, dictate: Vec<u32>, command: Vec<u32>, meeting: Vec<u32>) {
    let shortcuts = [
        ("dictate", "Ditar (segure e fale; solte para inserir)", trigger(&dictate, "space")),
        ("command", "Modo comando (diga o que fazer com o texto selecionado)", trigger(&command, "space")),
        ("meeting", "Iniciar ou parar a gravação de uma reunião", trigger(&meeting, "m")),
    ];
    crate::linux::rt().spawn(async move {
        if let Err(e) = run(tx, shortcuts).await {
            log::warn!("atalhos globais indisponíveis: {e:#}");
            *BOUND.lock() = Some(Err(format!("{e:#}")));
        }
    });
}

async fn run(tx: Sender<HotkeyEvent>, shortcuts: [(&str, &str, String); 3]) -> anyhow::Result<()> {
    use ashpd::desktop::CreateSessionOptions;
    use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut, Shortcut};
    let store = |list: &[Shortcut]| {
        let list = list.iter().map(|s| (s.id().to_string(), s.trigger_description().to_string())).collect();
        *BOUND.lock() = Some(Ok(list));
    };
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session(CreateSessionOptions::default()).await?;
    let new: Vec<NewShortcut> =
        shortcuts.iter().map(|(id, desc, t)| NewShortcut::new(*id, *desc).preferred_trigger(t.as_str())).collect();
    let bound = portal.bind_shortcuts(&session, &new, None, BindShortcutsOptions::default()).await?.response()?;
    store(bound.shortcuts());
    let mut down = Box::pin(portal.receive_activated().await?);
    let mut up = Box::pin(portal.receive_deactivated().await?);
    let mut changed = Box::pin(portal.receive_shortcuts_changed().await?);
    loop {
        let ev = tokio::select! {
            Some(a) = down.next() => match a.shortcut_id() {
                "dictate" => HotkeyEvent::DictateDown,
                "command" => HotkeyEvent::CommandDown,
                "meeting" => HotkeyEvent::Meeting,
                _ => continue,
            },
            Some(d) = up.next() => match d.shortcut_id() {
                "dictate" => HotkeyEvent::DictateUp,
                "command" => HotkeyEvent::CommandUp,
                _ => continue,
            },
            Some(c) = changed.next() => {
                store(c.shortcuts());
                continue;
            }
            else => break,
        };
        if tx.send(ev).is_err() {
            break;
        }
    }
    drop(session);
    Ok(())
}

/// No Linux as teclas são definidas no sistema: estas funções não têm efeito.
pub fn set_hotkeys(_dictate: Vec<u32>, _command: Vec<u32>, _meeting: Vec<u32>) {}
pub fn set_recording(_recording: bool) {}
pub fn begin_capture() {}
pub fn cancel_capture() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_follow_the_xdg_format() {
        assert_eq!(trigger(&[vk::CONTROL, vk::WIN], "space"), "CTRL+LOGO+space");
        assert_eq!(trigger(&[vk::CONTROL, vk::WIN, 0x4D], "m"), "CTRL+LOGO+m");
        assert_eq!(trigger(&[vk::RALT], "space"), "ALT+space");
        assert_eq!(trigger(&[0x77], "space"), "F8");
    }
}
