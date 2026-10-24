//! Peças só do Linux: os portais do desktop (atalhos globais, inserção de texto, segundo
//! plano, avisos), a bandeja e a instância única. Rodam num runtime assíncrono próprio.

pub mod instance;
pub mod tray;

use std::sync::OnceLock;

pub fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("portal")
            .enable_all()
            .build()
            .expect("runtime dos portais")
    })
}

/// Aviso do sistema (portal de notificações), sem abrir janela nem roubar o foco.
pub fn notify(text: &str) {
    let text = text.to_string();
    rt().spawn(async move {
        use ashpd::desktop::notification::{Notification, NotificationProxy, Priority};
        let result = async {
            NotificationProxy::new()
                .await?
                .add_notification("wisper", Notification::new("Wisper").body(text.as_str()).priority(Priority::Low))
                .await
        };
        if let Err(e) = result.await {
            log::warn!("aviso do sistema falhou: {e}");
        }
    });
}

/// Bytes aleatórios do sistema.
pub fn random(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).expect("/dev/urandom");
    buf
}
