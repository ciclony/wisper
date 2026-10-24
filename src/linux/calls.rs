//! Linux: a detecção de chamadas usa o registro de privacidade do Windows, que não existe
//! aqui; o atalho de reunião continua funcionando.

use crate::engine::Shared;

pub fn watch(_shared: Shared) {}
