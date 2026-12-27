//! Gravação de um canal em segundo plano, da mesma conexão de quem está assistindo.

use super::antena::{espaco_livre, sintonizar};
use super::gravador::Gravador;
use super::{DEFEITO, SEGUNDO, Tempo};
use crate::formato::Fonte;
use crate::rede::falha;
use crate::trancar;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

const SOBRA: u64 = 1024 * 1024 * 1024;
/// Sem nada chegando por este tempo, desiste.
const PACIENCIA: Duration = Duration::from_secs(600);

pub struct Gravar {
    pub canal: String,
    pub programa: String,
    pub fontes: Vec<Fonte>,
    /// A fonte que está tocando, para usar a mesma conexão.
    pub primeira: usize,
    pub altura_maxima: u32,
    /// Ponto do canal em que começa; sem ele, agora.
    pub desde: Option<Tempo>,
    /// Fim, em segundos desde 1970.
    pub ate: Option<i64>,
    /// Caminho sem extensão.
    pub arquivo: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Situacao {
    pub bytes: u64,
    pub dura: Tempo,
    pub caminho: Option<PathBuf>,
    /// Está sem sinal e tentando de novo.
    pub espera: bool,
    /// Por que parou antes da hora.
    pub erro: Option<String>,
    pub terminou: bool,
}

pub struct Gravacao {
    pub canal: String,
    pub programa: String,
    pub ate: Option<i64>,
    parar: Arc<AtomicBool>,
    situacao: Mutex<Situacao>,
    acabou: Condvar,
}

impl Gravacao {
    /// `avisar` é chamado de outra thread quando ela termina.
    pub fn comecar(g: Gravar, avisar: impl Fn() + Send + 'static) -> Arc<Self> {
        let esta = Arc::new(Self {
            canal: g.canal.clone(),
            programa: g.programa.clone(),
            ate: g.ate,
            parar: Arc::default(),
            situacao: Mutex::default(),
            acabou: Condvar::new(),
        });
        let e = Arc::clone(&esta);
        let r = thread::Builder::new().name("gravacao".into()).spawn(move || {
            // SAFETY: só pede ao Windows para não suspender enquanto esta thread grava.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            // Se a leitura quebrar, a gravação ainda termina, com o motivo.
            let r = catch_unwind(AssertUnwindSafe(|| e.gravar(&g))).unwrap_or_else(|_| Err(falha(DEFEITO)));
            let erro = r.err().map(|x| x.to_string());
            let mut s = e.trancar();
            s.erro = erro;
            s.terminou = true;
            drop(s);
            e.acabou.notify_all();
            avisar();
        });
        if let Err(x) = r {
            let mut s = esta.trancar();
            s.erro = Some(x.to_string());
            s.terminou = true;
        }
        esta
    }

    pub fn parar(&self) {
        self.parar.store(true, Relaxed);
    }

    /// Espera o arquivo ser fechado, como ao sair do app.
    pub fn esperar(&self, prazo: Duration) {
        let s = self.trancar();
        _ = self.acabou.wait_timeout_while(s, prazo, |s| !s.terminou);
    }

    pub fn situacao(&self) -> Situacao {
        self.trancar().clone()
    }

    fn trancar(&self) -> MutexGuard<'_, Situacao> {
        trancar(&self.situacao)
    }

    fn chega(&self) -> bool {
        let agora = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.parar.load(Relaxed) || self.ate.is_some_and(|a| agora >= a)
    }

    fn gravar(&self, g: &Gravar) -> io::Result<()> {
        let pasta = g.arquivo.parent().unwrap_or(&g.arquivo).to_path_buf();
        std::fs::create_dir_all(&pasta)?;
        let mut saida = Gravador::novo(g.arquivo.clone());
        // Cada fonte tem a própria contagem de tempo; no arquivo, uma emenda na outra.
        let mut ultimo: Option<Tempo> = None;
        let mut chegou = Instant::now();
        let mut motivo = String::from(if g.fontes.is_empty() {
            "nenhum endereço para gravar"
        } else {
            "parou antes de chegar a imagem"
        });
        let mut desde = g.desde;
        let mut conferiu = Instant::now();
        for volta in 0.. {
            if self.chega() || g.fontes.is_empty() {
                break;
            }
            if chegou.elapsed() > PACIENCIA {
                saida.terminar()?;
                return Err(falha(motivo));
            }
            let fonte = &g.fontes[(g.primeira + volta) % g.fontes.len()];
            let aberta = sintonizar(fonte, g.altura_maxima, 0, false, Arc::clone(&self.parar));
            let mut d = match aberta {
                Ok(d) => d,
                Err(e) => {
                    motivo = e.to_string();
                    self.trancar().espera = true;
                    self.dormir(Duration::from_secs(3));
                    continue;
                }
            };
            if let Some(t) = desde.take()
                && d.antena().is_some()
            {
                d.buscar(t)?;
            }
            let com_fim = d.duracao().is_some();
            let mut desloca = None;
            while !self.chega() {
                let mut p = match d.proximo() {
                    Ok(Some(p)) => p,
                    Ok(None) if com_fim => return self.fechar(saida, &motivo),
                    Ok(None) => {
                        motivo = "o canal parou de transmitir".into();
                        break;
                    }
                    Err(e) => {
                        motivo = e.to_string();
                        break;
                    }
                };
                chegou = Instant::now();
                p.pts += *desloca.get_or_insert_with(|| ultimo.map_or(0, |u| u + SEGUNDO / 25 - p.pts));
                ultimo = ultimo.max(Some(p.pts));
                if let Err(e) = saida.receber(&p) {
                    // Disco cheio, por exemplo: o que já foi gravado ainda serve.
                    _ = saida.terminar();
                    self.anotar(&saida);
                    return Err(e);
                }
                if conferiu.elapsed() > Duration::from_secs(1) || self.trancar().espera {
                    conferiu = Instant::now();
                    self.anotar(&saida);
                    if espaco_livre(&pasta) < SOBRA {
                        saida.terminar()?;
                        return Err(falha("o disco está quase cheio"));
                    }
                }
            }
            if !self.chega() {
                self.trancar().espera = true;
                self.dormir(Duration::from_secs(1));
            }
        }
        self.fechar(saida, &motivo)
    }

    /// `motivo` é o que se diz quando não sobrou arquivo nenhum.
    fn fechar(&self, mut saida: Gravador, motivo: &str) -> io::Result<()> {
        saida.terminar()?;
        self.anotar(&saida);
        if saida.caminho.is_none() {
            return Err(falha(motivo));
        }
        Ok(())
    }

    fn dormir(&self, quanto: Duration) {
        let ate = Instant::now() + quanto;
        while Instant::now() < ate && !self.chega() {
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn anotar(&self, g: &Gravador) {
        let mut s = self.trancar();
        s.bytes = g.bytes;
        s.dura = g.dura;
        s.caminho.clone_from(&g.caminho);
        s.espera = false;
    }
}
