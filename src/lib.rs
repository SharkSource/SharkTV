pub mod atualizacao;
pub mod biblioteca;
pub mod dados;
pub mod filtros;
pub mod formato;
pub mod imagens;
pub mod jogos;
pub mod legendas;
pub mod notas;
pub mod player;
pub mod rede;
pub mod relacionados;
pub mod seguidas;
pub mod trechos;

use std::sync::{Mutex, MutexGuard};

/// Tranca mesmo que outra thread tenha quebrado com a trava na mão: melhor seguir do que cair junto.
pub fn trancar<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
