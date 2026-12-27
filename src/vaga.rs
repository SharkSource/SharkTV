//! Lugar de um vídeo que precisa ser preparado antes de tocar: um de cada vez, solto quando o
//! player muda de fonte ou fecha.

use crate::rede::recusa;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

pub(crate) struct Vaga<T> {
    /// Um preparo de cada vez.
    abrindo: Mutex<()>,
    controle: Mutex<Controle<T>>,
}

struct Controle<T> {
    permitidos: Vec<String>,
    abrindo: Option<Arc<AtomicBool>>,
    ativo: Option<(String, Arc<T>)>,
}

/// O que o vídeo aberto está fazendo, para a tela de espera.
pub(crate) enum Momento<T> {
    Abrindo,
    Aberto(Arc<T>),
}

impl<T> Vaga<T> {
    pub const fn nova() -> Self {
        Self {
            abrindo: Mutex::new(()),
            controle: Mutex::new(Controle {
                permitidos: Vec::new(),
                abrindo: None,
                ativo: None,
            }),
        }
    }

    fn controle(&self) -> MutexGuard<'_, Controle<T>> {
        self.controle.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Diz o que pode ser aberto a partir de agora; o que ficou de fora é fechado.
    pub fn permitir(&self, urls: Vec<String>) {
        let mut c = self.controle();
        c.permitidos = urls;
        if let Some(f) = c.abrindo.take() {
            f.store(true, Relaxed);
        }
        if c.ativo.as_ref().is_some_and(|a| !c.permitidos.contains(&a.0)) {
            c.ativo = None;
        }
    }

    /// O player ficou com esta fonte: outra tentativa já aberta não serve mais.
    pub fn ficou(&self, url: &str) {
        let mut c = self.controle();
        if c.ativo.as_ref().is_some_and(|a| a.0 != url) {
            c.ativo = None;
        }
    }

    pub fn momento(&self) -> Option<Momento<T>> {
        let c = self.controle();
        if c.abrindo.is_some() {
            return Some(Momento::Abrindo);
        }
        c.ativo.as_ref().map(|a| Momento::Aberto(Arc::clone(&a.1)))
    }

    /// O vídeo de `url`, preparado por `novo` se ainda não estiver aberto. A marca passada a `novo`
    /// fica verdadeira quando ele deve desistir.
    pub fn pegar(&self, url: &str, novo: impl FnOnce(&Arc<AtomicBool>) -> io::Result<T>) -> io::Result<Arc<T>> {
        let _um = self.abrindo.lock().unwrap_or_else(|e| e.into_inner());
        let fim = Arc::new(AtomicBool::new(false));
        {
            let mut c = self.controle();
            if !c.permitidos.iter().any(|p| p == url) {
                return Err(recusa("o vídeo foi fechado"));
            }
            if let Some(a) = c.ativo.as_ref().filter(|a| a.0 == url) {
                return Ok(Arc::clone(&a.1));
            }
            c.ativo = None;
            c.abrindo = Some(Arc::clone(&fim));
        }
        let r = novo(&fim);
        let mut c = self.controle();
        if fim.load(Relaxed) {
            // Quem cancelou já tirou a marca, que pode ser de outro.
            return Err(recusa("o vídeo foi fechado"));
        }
        c.abrindo = None;
        let a = Arc::new(r?);
        c.ativo = Some((url.into(), Arc::clone(&a)));
        Ok(a)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn so_abre_o_permitido_e_solta_o_resto() {
        let v = Vaga::<u8>::nova();
        assert!(v.pegar("a", |_| Ok(1)).is_err());
        v.permitir(vec!["a".into(), "b".into()]);
        let a = v.pegar("a", |_| Ok(1)).unwrap();
        assert_eq!(*v.pegar("a", |_| Ok(9)).unwrap(), 1);
        assert_eq!(Arc::strong_count(&a), 2);
        v.ficou("b");
        assert_eq!(Arc::strong_count(&a), 1);
        // Fechado no meio do preparo: não fica nada aberto.
        let r = v.pegar("b", |fim| {
            v.permitir(Vec::new());
            assert!(fim.load(Relaxed));
            Ok(2)
        });
        assert!(r.is_err() && v.momento().is_none());
    }
}
