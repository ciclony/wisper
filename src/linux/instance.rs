//! Instância única: a primeira abre um socket local; as seguintes pedem a ela que mostre
//! a janela e saem (abrir o Wisper pelo menu de apps traz a janela de volta).

use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};

pub fn acquire() -> bool {
    let path = crate::settings::data_dir().join("instance.sock");
    if let Ok(mut s) = UnixStream::connect(&path) {
        let _ = s.write_all(b"show");
        return false;
    }
    // Socket de uma execução que terminou sem apagá-lo.
    let _ = std::fs::remove_file(&path);
    match UnixListener::bind(&path) {
        Ok(listener) => {
            std::thread::Builder::new()
                .name("instance".into())
                .spawn(move || {
                    for _ in listener.incoming().flatten() {
                        if let Some(show) = crate::overlay::SHOW_REQUEST.get() {
                            show();
                        }
                    }
                })
                .expect("thread da instância");
        }
        Err(e) => log::warn!("instância única indisponível: {e}"),
    }
    true
}
