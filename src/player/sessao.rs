//! Junta tudo: uma thread lê a rede, uma cuida do vídeo e uma do som.
//! O relógio segue o som; sem som, segue o tempo do computador.

use super::antena::{Antena, sintonizar};
use super::audio::Placa;
use super::decod::{self, Som};
use super::legenda::Fala;
use super::ritmo::Ritmo;
use super::tela::{Quadro, Tela};
use super::{DEFEITO, Demux, Pacote, SEGUNDO, Tempo, Trilha, fonte};
use crate::formato::Fonte;
use crate::{imagens, trancar};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fase {
    #[default]
    Parado,
    Abrindo,
    Carregando,
    Tocando,
    Pausado,
    Fim,
    Erro,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Audio {
    pub id: u32,
    pub nome: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Estado {
    pub fase: Fase,
    pub erro: String,
    /// Algo que não impede de assistir, como um som sem decodificador.
    pub aviso: String,
    pub posicao: Tempo,
    /// `None` em canais ao vivo.
    pub duracao: Option<Tempo>,
    /// Em canais: o mais antigo que dá para rever e o ponto ao vivo.
    pub janela: Option<(Tempo, Tempo)>,
    pub audios: Vec<Audio>,
    pub audio: Option<u32>,
    pub legendas: Vec<Audio>,
    pub legenda: Option<u32>,
    /// Fala que está na tela.
    pub texto: String,
    /// Quanto as falas foram atrasadas (ou adiantadas, se negativo) pelo usuário.
    pub atraso: Tempo,
    pub velocidade: f64,
    /// Tamanho da imagem, em pontos.
    pub imagem: (u32, u32),
    /// Posição da fonte em uso na lista recebida.
    pub fonte: usize,
    pub tem_video: bool,
    pub quadros: u64,
    pub perdidos: u64,
}

/// O que tocar e como.
pub struct Pedido {
    pub fontes: Vec<Fonte>,
    pub primeira: usize,
    pub inicio: Tempo,
    pub altura_maxima: u32,
    /// Em canais, quanto guardar para rever; zero só deixa pausar por instantes.
    pub canal: Option<Tempo>,
}

/// Número da legenda que veio de fora do vídeo.
pub const EXTERNA: u32 = u32::MAX;

type Avisar = Arc<dyn Fn() + Send + Sync>;

/// Memória e tempo guardados à frente do que está na tela.
const FILA_BYTES: usize = 24 * 1024 * 1024;
const FILA_MAXIMA: usize = 80 * 1024 * 1024;
const FILA_TEMPO: Tempo = 12 * SEGUNDO;
/// Depois que o vídeo parou por falta de rede, vale guardar mais.
const FILA_TEMPO_RUIM: Tempo = 45 * SEGUNDO;
const CAIU: &str = "A conexão caiu. Tentando de novo…";
/// Quanto esperar a rede voltar antes de desistir do que estava tocando.
const PACIENCIA: Duration = Duration::from_secs(300);
/// Quadros prontos, esperando a hora de aparecer.
const PRONTOS: usize = 3;

pub struct Player {
    /// Sem tela, como nas rádios, só o som é decodificado.
    tela: Option<Arc<Tela>>,
    atual: Option<Arc<Nucleo>>,
    volume: Arc<AtomicU32>,
    /// O código da saída de som escolhida; nada é a padrão do Windows.
    saida: Arc<Mutex<Option<String>>>,
    avisar: Avisar,
    velocidade: f64,
    com_legenda: bool,
}

impl Player {
    /// `avisar` é chamado de outra thread quando a fase muda.
    pub fn novo(tela: Option<Arc<Tela>>, avisar: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            tela,
            atual: None,
            volume: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            saida: Arc::default(),
            avisar: Arc::new(avisar),
            velocidade: 1.0,
            com_legenda: false,
        }
    }

    /// Vale também para os próximos vídeos deste player; canais ao vivo seguem em 1.
    pub fn velocidade(&mut self, v: f64) {
        self.velocidade = v.clamp(0.25, 4.0);
        let v = self.velocidade;
        self.mudar(|i| {
            i.pedida = v;
            i.acertar_velocidade();
        });
    }

    /// Liga a legenda sozinha nos próximos vídeos, em português quando houver.
    pub fn com_legenda(&mut self, sim: bool) {
        self.com_legenda = sim;
    }

    pub fn escolher_legenda(&self, id: Option<u32>) {
        self.mudar(|i| i.trocar_legenda = Some(id));
    }

    /// Mostra falas de um arquivo, no lugar das do vídeo.
    pub fn legenda_externa(&self, nome: String, falas: Vec<Fala>) {
        self.mudar(|i| {
            i.externa = Some((nome, falas));
            i.somar_externa();
            i.atraso = 0;
            i.trocar_legenda = Some(Some(EXTERNA));
        });
    }

    pub fn atrasar_legenda(&self, t: Tempo) {
        self.mudar(|i| i.atraso = t.clamp(-60 * SEGUNDO, 60 * SEGUNDO));
    }

    pub fn preencher(&self, sim: bool) {
        if let Some(t) = &self.tela {
            t.preencher(sim);
            self.mudar(|_| {});
        }
    }

    /// Toca a primeira fonte que funcionar, a partir de `inicio`.
    pub fn tocar(&mut self, p: Pedido) {
        self.parar();
        let n = Arc::new(Nucleo {
            parar: Arc::default(),
            interno: Mutex::new(Interno {
                carregando: true,
                fase_geral: Fase::Abrindo,
                pedida: self.velocidade,
                com_legenda: self.com_legenda,
                fonte: p.primeira,
                ..Interno::default()
            }),
            com_tela: self.tela.is_some(),
            dados: Condvar::new(),
            espaco: Condvar::new(),
            volume: Arc::clone(&self.volume),
            saida: Arc::clone(&self.saida),
            avisar: Arc::clone(&self.avisar),
        });
        self.atual = Some(Arc::clone(&n));
        imagens::com_video(self.tela.is_some());
        let (a, b, c) = (Arc::clone(&n), Arc::clone(&n), Arc::clone(&n));
        let criar = |nome: &str, f: Box<dyn FnOnce() + Send>| {
            let r = thread::Builder::new()
                .name(nome.into())
                .stack_size(super::PILHA)
                .spawn(f);
            if let Err(e) = r {
                n.mudar(|i| {
                    i.fase_geral = Fase::Erro;
                    i.erro = e.to_string();
                });
            }
        };
        criar("rede", Box::new(move || rede(&a, &p)));
        if let Some(tela) = self.tela.clone() {
            criar("video", Box::new(move || Video::novo(&b, &tela).rodar()));
        }
        criar("audio", Box::new(move || tocar_som(&c)));
    }

    /// Não espera as threads: elas percebem a marca e saem sozinhas.
    pub fn parar(&mut self) {
        if let Some(n) = self.atual.take() {
            n.parar.store(true, Relaxed);
            // Libera já a memória das filas.
            let mut i = n.trancar();
            i.video = VecDeque::new();
            i.audio = VecDeque::new();
            i.antena = None;
            drop(i);
            n.dados.notify_all();
            n.espaco.notify_all();
            imagens::com_video(false);
            if let Some(t) = &self.tela {
                t.apagar();
            }
        }
    }

    pub fn estado(&self) -> Estado {
        self.atual
            .as_ref()
            .map_or_else(Estado::default, |n| n.trancar().estado())
    }

    pub fn pausar(&self, sim: bool) {
        self.mudar(|i| {
            i.pausado = sim;
            if !sim && i.busca.is_none() {
                // Ficou parado tanto tempo que este ponto já foi descartado.
                let agora = i.relogio.agora();
                if i.janela().is_some_and(|j| agora < j.0) {
                    i.busca = Some(agora);
                }
            }
            i.atualizar_relogio();
        });
    }

    pub fn buscar(&self, t: Tempo) {
        self.mudar(|i| {
            if i.duracao.is_some() || i.antena.is_some() {
                i.busca = Some(i.limitar(t));
            }
        });
    }

    pub fn escolher_audio(&self, id: u32) {
        self.mudar(|i| i.escolher = Some(id));
    }

    /// 0.0 a 1.0.
    pub fn volume(&self, v: f32) {
        self.volume.store(v.clamp(0.0, 1.0).to_bits(), Relaxed);
    }

    /// O código de uma das `saidas`, ou nada para a padrão do Windows. Vale também para os próximos vídeos.
    pub fn saida(&self, id: Option<String>) {
        *trancar(&self.saida) = id;
    }

    pub fn redimensionar(&self, pixels: (u32, u32), escala: (f32, f32)) {
        if let Some(t) = &self.tela {
            t.redimensionar(pixels, escala);
            self.mudar(|_| {});
        }
    }

    fn mudar(&self, f: impl FnOnce(&mut Interno)) {
        if let Some(n) = &self.atual {
            let mut i = n.trancar();
            let antes = i.fase();
            f(&mut i);
            let mudou = i.fase() != antes;
            drop(i);
            n.dados.notify_all();
            n.espaco.notify_all();
            if mudou {
                (n.avisar)();
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.parar();
    }
}

struct Relogio {
    base: Option<Tempo>,
    marco: Option<Instant>,
    velocidade: f64,
}

impl Default for Relogio {
    fn default() -> Self {
        Self {
            base: None,
            marco: None,
            velocidade: 1.0,
        }
    }
}

impl Relogio {
    fn agora(&self) -> Tempo {
        self.base.unwrap_or(0)
            + self.marco.map_or(0, |m| {
                (m.elapsed().as_nanos() as f64 / 100.0 * self.velocidade) as Tempo
            })
    }

    fn fixar(&mut self, t: Option<Tempo>) {
        self.base = t;
        self.marco = self.marco.map(|_| Instant::now());
    }

    fn acelerar(&mut self, v: f64) {
        self.base = self.base.map(|_| self.agora());
        self.marco = self.marco.map(|_| Instant::now());
        self.velocidade = v;
    }

    fn andar(&mut self, sim: bool) {
        if sim != self.marco.is_some() {
            self.base = self.base.map(|_| self.agora());
            self.marco = sim.then(Instant::now);
        }
    }

    /// Aproxima do som aos poucos; só salta quando a diferença é grande.
    fn ajustar(&mut self, t: Tempo) {
        let d = t - self.agora();
        if let Some(b) = &mut self.base {
            *b += if d.abs() > SEGUNDO / 20 { d } else { d / 8 };
        }
    }
}

#[derive(Default)]
struct Interno {
    video: VecDeque<Pacote>,
    audio: VecDeque<Pacote>,
    bytes: usize,
    cheio: bool,
    /// A rede entregou tudo.
    fim: bool,
    /// Muda quando a linha do tempo recomeça (avançar, trocar de fonte).
    serie: u64,
    pausado: bool,
    carregando: bool,
    /// Decodificando do quadro-chave até o ponto pedido; o relógio espera.
    alcancando: bool,
    /// Já tocou nesta série: uma nova espera guarda mais folga.
    tocou: bool,
    /// Vezes em que a rede não deu conta.
    travadas: u32,
    /// Ponto em que a fonte que está sendo aberta vai começar.
    retomada: Tempo,
    relogio: Relogio,
    busca: Option<Tempo>,
    escolher: Option<u32>,
    trocar_legenda: Option<Option<u32>>,
    /// Vídeo sem decodificador: tenta a próxima fonte.
    recusada: Option<String>,
    fase_geral: Fase,
    erro: String,
    aviso: String,
    duracao: Option<Tempo>,
    antena: Option<Arc<Antena>>,
    audios: Vec<Audio>,
    audio_atual: Option<u32>,
    legendas: Vec<Audio>,
    legenda: Option<u32>,
    com_legenda: bool,
    falas: VecDeque<Fala>,
    externa: Option<(String, Vec<Fala>)>,
    atraso: Tempo,
    texto: String,
    /// Velocidade escolhida; só vale em vídeos com fim.
    pedida: f64,
    imagem: (u32, u32),
    fonte: usize,
    tem_video: bool,
    quadros: u64,
    perdidos: u64,
}

impl Interno {
    fn fase(&self) -> Fase {
        match self.fase_geral {
            Fase::Tocando if self.pausado => Fase::Pausado,
            Fase::Tocando if self.carregando || self.alcancando => Fase::Carregando,
            f => f,
        }
    }

    fn estado(&self) -> Estado {
        Estado {
            fase: self.fase(),
            erro: self.erro.clone(),
            aviso: self.aviso.clone(),
            posicao: self.busca.unwrap_or_else(|| match self.relogio.base {
                None if self.fase_geral == Fase::Abrindo => self.retomada,
                _ => self.relogio.agora(),
            }),
            duracao: self.duracao,
            janela: self.janela(),
            audios: self.audios.clone(),
            audio: self.audio_atual,
            legendas: self.legendas.clone(),
            legenda: self.legenda,
            texto: self.texto.clone(),
            atraso: self.atraso,
            velocidade: self.relogio.velocidade,
            imagem: self.imagem,
            fonte: self.fonte,
            tem_video: self.tem_video,
            quadros: self.quadros,
            perdidos: self.perdidos,
        }
    }

    fn janela(&self) -> Option<(Tempo, Tempo)> {
        self.antena.as_ref()?.janela()
    }

    /// O vídeo andou de novo: o aviso de conexão perdida sai, os outros ficam.
    fn voltou(&mut self) {
        if self.aviso == CAIU {
            self.aviso.clear();
        }
    }

    /// Dá para reler a partir de um ponto qualquer.
    fn volta(&self) -> bool {
        self.duracao.is_some() || self.antena.is_some()
    }

    fn limitar(&self, t: Tempo) -> Tempo {
        match (self.duracao, self.janela()) {
            (Some(d), _) => t.clamp(0, (d - SEGUNDO).max(0)),
            (None, Some((a, b))) => t.clamp(a, b),
            (None, None) => t,
        }
    }

    fn somar_externa(&mut self) {
        self.legendas.retain(|l| l.id != EXTERNA);
        self.legendas.extend(self.externa.as_ref().map(|e| Audio {
            id: EXTERNA,
            nome: e.0.clone(),
        }));
    }

    fn andando(&self) -> bool {
        self.fase_geral == Fase::Tocando
            && !self.pausado
            && !self.carregando
            && !self.alcancando
            && self.relogio.base.is_some()
    }

    fn acertar_velocidade(&mut self) {
        let v = if self.duracao.is_some() && self.pedida > 0.0 {
            self.pedida
        } else {
            1.0
        };
        if v != self.relogio.velocidade {
            self.relogio.acelerar(v);
        }
    }

    /// Fala do momento; `true` quando ela mudou.
    fn acertar_texto(&mut self, t: Tempo) -> bool {
        let t = t - self.atraso;
        let mut texto = String::new();
        let mut juntar = |f: &Fala| {
            if !texto.is_empty() {
                texto.push('\n');
            }
            texto.push_str(&f.texto);
        };
        match &self.externa {
            Some((_, v)) if self.legenda == Some(EXTERNA) => {
                let ate = v.partition_point(|f| f.inicio <= t);
                v[ate.saturating_sub(8)..ate]
                    .iter()
                    .filter(|f| f.fim > t)
                    .for_each(&mut juntar);
            }
            _ => {
                if self.falas.is_empty() && self.texto.is_empty() {
                    return false;
                }
                self.falas.retain(|f| f.fim > t);
                self.falas.iter().filter(|f| f.inicio <= t).for_each(&mut juntar);
            }
        }
        let mudou = texto != self.texto;
        self.texto = texto;
        mudou
    }

    fn atualizar_relogio(&mut self) {
        let a = self.andando();
        self.relogio.andar(a);
    }

    fn tempo_guardado(f: &VecDeque<Pacote>) -> Tempo {
        f.back().zip(f.front()).map_or(0, |(b, a)| b.pts - a.pts)
    }

    /// Fila que manda no carregamento.
    fn principal(&self) -> &VecDeque<Pacote> {
        if self.tem_video { &self.video } else { &self.audio }
    }

    fn esvaziar(&mut self, inicio: Option<Tempo>) {
        self.video.clear();
        self.audio.clear();
        self.falas.clear();
        self.texto.clear();
        self.bytes = 0;
        self.cheio = false;
        self.fim = false;
        self.serie += 1;
        self.carregando = true;
        self.alcancando = inicio.is_some() && self.tem_video;
        self.tocou = false;
        self.relogio.andar(false);
        self.relogio.fixar(inicio);
    }

    /// Acabou o que havia para tocar: espera a rede encher de novo.
    fn faltou(&mut self) {
        if !self.carregando {
            self.carregando = true;
            self.travadas += 1;
        }
    }

    /// Quanto guardar antes de voltar a tocar; cresce a cada parada, para elas não se repetirem.
    fn reserva(&self) -> Tempo {
        if self.tocou {
            (2 * SEGUNDO * Tempo::from(self.travadas.max(1))).min(8 * SEGUNDO)
        } else {
            SEGUNDO * 7 / 10
        }
    }

    fn conferir_espaco(&mut self) {
        let tempo = if self.travadas > 0 { FILA_TEMPO_RUIM } else { FILA_TEMPO };
        let guardado = Self::tempo_guardado(self.principal());
        let falta_um = self.tem_video && self.audio_atual.is_some() && (self.video.is_empty() || self.audio.is_empty());
        self.cheio = if self.cheio {
            // Só volta a ler depois de abrir espaço: a rede trabalha em blocos e descansa.
            self.bytes > FILA_BYTES * 3 / 4 || guardado > tempo * 3 / 4
        } else {
            self.bytes > FILA_MAXIMA || (!falta_um && (self.bytes > FILA_BYTES || guardado > tempo))
        };
    }

    fn retirar(&mut self, video: bool) -> Option<Pacote> {
        let p = if video {
            self.video.pop_front()
        } else {
            self.audio.pop_front()
        }?;
        self.bytes = self.bytes.saturating_sub(p.dados.len());
        Some(p)
    }
}

struct Nucleo {
    parar: Arc<AtomicBool>,
    com_tela: bool,
    interno: Mutex<Interno>,
    dados: Condvar,
    espaco: Condvar,
    volume: Arc<AtomicU32>,
    saida: Arc<Mutex<Option<String>>>,
    avisar: Avisar,
}

impl Nucleo {
    fn trancar(&self) -> MutexGuard<'_, Interno> {
        trancar(&self.interno)
    }

    fn vivo(&self) -> bool {
        !self.parar.load(Relaxed)
    }

    /// Altera o estado e avisa a interface se a fase mudou.
    fn mudar<T>(&self, f: impl FnOnce(&mut Interno) -> T) -> T {
        let mut i = self.trancar();
        let marca = |i: &Interno| {
            (
                i.fase(),
                i.fonte,
                i.audio_atual,
                i.audios.len(),
                i.legenda,
                i.legendas.len(),
                i.aviso.len(),
            )
        };
        let antes = marca(&i);
        let r = f(&mut i);
        i.atualizar_relogio();
        let mudou = marca(&i) != antes;
        drop(i);
        if mudou && self.vivo() {
            self.dados.notify_all();
            (self.avisar)();
        }
        r
    }

    /// Retira um pacote; acorda a rede quando abriu espaço.
    fn retirar(&self, video: bool, serie: u64) -> Option<Pacote> {
        let mut i = self.trancar();
        if i.serie != serie {
            return None;
        }
        let p = i.retirar(video);
        if i.cheio {
            i.conferir_espaco();
            if !i.cheio {
                self.espaco.notify_all();
            }
        }
        p
    }

    fn esperar(&self, ms: u64) {
        let i = self.trancar();
        if self.vivo() {
            _ = self.dados.wait_timeout(i, Duration::from_millis(ms));
        }
    }
}

enum Saiu {
    Parar,
    /// A fonte falhou, com o motivo.
    Falhou(String),
}

fn rede(n: &Nucleo, pedido: &Pedido) {
    decod::iniciar_thread();
    let Pedido {
        ref fontes,
        mut primeira,
        inicio,
        altura_maxima: altura,
        canal,
    } = *pedido;
    let mut motivo = String::from("nenhum endereço para tocar");
    let mut onde = inicio;
    // A última que tocou, desde quando nada toca e onde o vídeo estava da última vez.
    let mut boa = None;
    let mut parou = Instant::now();
    let mut caiu_em: Option<Tempo> = None;
    let mut passo = 0;
    let mut voltas: u32 = 0;
    loop {
        if passo == fontes.len() {
            // Todas falharam, mas uma tocava há pouco: é a rede, não o canal.
            let Some(b) = boa.filter(|_| parou.elapsed() < PACIENCIA) else {
                break;
            };
            voltas += 1;
            n.mudar(|i| i.aviso = CAIU.into());
            for _ in 0..(voltas * 2).min(5) * 10 {
                if !n.vivo() {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            (primeira, passo) = (b, 0);
        }
        let qual = (primeira + passo) % fontes.len();
        passo += 1;
        // Uma fonte que já tocou merece novas tentativas antes da próxima.
        let mut tentativas = 0;
        loop {
            let quadros = n.mudar(|i| {
                i.fase_geral = Fase::Abrindo;
                i.fonte = qual;
                i.recusada = None;
                i.tem_video = false;
                i.audios.clear();
                i.audio_atual = None;
                i.legendas.clear();
                i.legenda = None;
                i.imagem = (0, 0);
                i.antena = None;
                i.aviso.clear();
                if voltas > 0 || tentativas > 0 {
                    i.aviso = CAIU.into();
                }
                i.esvaziar(None);
                i.retomada = onde;
                i.quadros
            });
            let comeco = Instant::now();
            let tocar = || {
                let aberta = match canal {
                    Some(guardar) => sintonizar(&fontes[qual], altura, guardar, true, Arc::clone(&n.parar)),
                    None => fonte::abrir(&fontes[qual], altura),
                };
                match aberta {
                    Ok(d) => ler(n, d, onde),
                    Err(e) => Saiu::Falhou(e.to_string()),
                }
            };
            // Um arquivo que quebre a leitura conta como fonte com defeito.
            let saiu = catch_unwind(AssertUnwindSafe(tocar)).unwrap_or_else(|_| Saiu::Falhou(DEFEITO.into()));
            if !n.vivo() {
                return;
            }
            let Saiu::Falhou(e) = saiu else { return };
            motivo = e;
            let (tocou, desta_vez, recusada, com_fim) = {
                let i = n.trancar();
                if i.duracao.is_some() && i.relogio.base.is_some() {
                    onde = i.relogio.agora();
                }
                (
                    i.quadros > 0 || i.tocou,
                    i.quadros > quadros || i.tocou,
                    i.recusada.is_some(),
                    i.duracao.is_some(),
                )
            };
            if comeco.elapsed() > Duration::from_secs(60) {
                tentativas = 0;
            }
            if desta_vez && !recusada {
                boa = Some(qual);
                // Um vídeo que cai sempre no mesmo ponto está com defeito: insistir tem limite.
                if !com_fim || caiu_em.is_none_or(|t| (onde - t).abs() > 5 * SEGUNDO) {
                    parou = Instant::now();
                    voltas = 0;
                    caiu_em = Some(onde);
                }
            }
            tentativas += 1;
            if !tocou || recusada || tentativas > 2 {
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
    }
    n.mudar(|i| {
        i.fase_geral = Fase::Erro;
        i.erro = motivo;
        i.video.clear();
        i.audio.clear();
    });
}

fn ler(n: &Nucleo, mut d: Box<dyn Demux>, inicio: Tempo) -> Saiu {
    let duracao = d.duracao();
    let mut legendas: Vec<Audio> = d.legendas().into_iter().map(|(id, nome)| Audio { id, nome }).collect();
    numerar(&mut legendas, "Legenda");
    // Escolhida antes de ler o primeiro quadro, para não ter de voltar.
    let legenda = {
        let i = n.trancar();
        (i.com_legenda, i.externa.is_some())
    };
    let legenda = legenda.0.then(|| {
        if legenda.1 {
            return Some(EXTERNA);
        }
        let l = legendas
            .iter()
            .find(|l| l.nome.starts_with("Portugu"))
            .or(legendas.first())?;
        d.escolher_legenda(Some(l.id));
        Some(l.id)
    });
    let mut base = None;
    if inicio > 0 && duracao.is_some_and(|t| inicio < t - 5 * SEGUNDO) {
        match d.buscar(inicio) {
            Ok(true) => base = Some(inicio),
            Ok(false) => {}
            Err(e) => return Saiu::Falhou(e.to_string()),
        }
    }
    n.mudar(|i| {
        i.duracao = duracao;
        i.antena = d.antena();
        i.legendas = legendas;
        i.somar_externa();
        i.legenda = legenda.flatten();
        i.acertar_velocidade();
        i.fase_geral = Fase::Tocando;
        i.relogio.fixar(base);
        i.alcancando = base.is_some();
    });
    let mut conhecidas: [Option<Arc<Trilha>>; 2] = [None, None];
    loop {
        // Pedidos da interface e espera por espaço.
        let (busca, escolher, trocar) = {
            let mut i = n.trancar();
            loop {
                if !n.vivo() {
                    return Saiu::Parar;
                }
                if let Some(e) = &i.recusada {
                    return Saiu::Falhou(e.clone());
                }
                if i.busca.is_some() || i.escolher.is_some() || i.trocar_legenda.is_some() || !(i.cheio || i.fim) {
                    let busca = i.busca;
                    i.busca = busca.map(|t| i.limitar(t));
                    break (i.busca, i.escolher.take(), i.trocar_legenda.take());
                }
                i = n
                    .espaco
                    .wait_timeout(i, Duration::from_secs(5))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };
        if let Some(id) = trocar {
            let reler = d.escolher_legenda(id.filter(|id| *id != EXTERNA));
            n.mudar(|i| {
                i.legenda = id;
                i.com_legenda = id.is_some();
                i.falas.clear();
                i.texto.clear();
                if reler && i.duracao.is_some() {
                    let t = i.relogio.agora();
                    i.busca.get_or_insert(t);
                }
            });
            if let Some(id) = escolher {
                n.trancar().escolher = Some(id);
            }
            continue;
        }
        if let Some(t) = busca {
            match d.buscar(t) {
                Ok(foi) => n.mudar(|i| {
                    // Outro pedido pode ter chegado enquanto este era atendido.
                    if i.busca == Some(t) {
                        i.busca = None;
                    }
                    if foi {
                        i.fase_geral = Fase::Tocando;
                        i.esvaziar(Some(t));
                    }
                }),
                Err(e) => return Saiu::Falhou(e.to_string()),
            }
            n.dados.notify_all();
            continue;
        }
        if let Some(id) = escolher {
            d.escolher_audio(id);
            conhecidas[1] = None;
            let agora = n.mudar(|i| {
                i.audio_atual = Some(id);
                i.audio.clear();
                i.bytes = i.video.iter().map(|p| p.dados.len()).sum();
                i.volta().then(|| i.relogio.agora())
            });
            // Quando dá, relê do ponto atual para o novo som entrar na hora.
            if let Some(t) = agora {
                n.trancar().busca.get_or_insert(t);
                continue;
            }
        }
        d.folga({
            let i = n.trancar();
            Interno::tempo_guardado(i.principal())
        });
        let lido = d.proximo();
        if d.reler() {
            let mut i = n.trancar();
            let t = i.relogio.agora();
            i.busca.get_or_insert(t);
            continue;
        }
        let falas = d.falas();
        if !falas.is_empty() {
            let mut i = n.trancar();
            for f in falas {
                // Pedaços vizinhos do WebVTT repetem a mesma fala.
                if !i.falas.contains(&f) {
                    i.falas.push_back(f);
                }
            }
        }
        match lido {
            Err(e) => return Saiu::Falhou(e.to_string()),
            Ok(None) => {
                n.mudar(|i| {
                    i.fim = true;
                    i.carregando = false;
                    i.voltou();
                });
                n.dados.notify_all();
            }
            Ok(Some(p)) => {
                let video = p.trilha.codec.eh_video();
                if video && !n.com_tela {
                    continue;
                }
                let c = &mut conhecidas[usize::from(!video)];
                if c.as_ref().is_none_or(|t| !Arc::ptr_eq(t, &p.trilha)) {
                    *c = Some(Arc::clone(&p.trilha));
                    trilhas(n, d.as_mut());
                }
                let mut i = n.trancar();
                if !video && i.audio_atual != Some(p.trilha.id) {
                    continue;
                }
                let vazia = if video { i.video.is_empty() } else { i.audio.is_empty() };
                i.bytes += p.dados.len();
                if video {
                    i.video.push_back(p)
                } else {
                    i.audio.push_back(p)
                }
                i.conferir_espaco();
                if i.carregando {
                    let precisa = i.reserva();
                    if i.cheio || Interno::tempo_guardado(i.principal()) >= precisa {
                        drop(i);
                        n.mudar(|i| {
                            i.carregando = false;
                            i.tocou = true;
                            i.voltou();
                        });
                        continue;
                    }
                }
                drop(i);
                if vazia {
                    n.dados.notify_all();
                }
            }
        }
    }
}

/// Dá nome às trilhas que vieram sem.
fn numerar(v: &mut [Audio], nome: &str) {
    for (i, a) in v.iter_mut().enumerate() {
        if a.nome.is_empty() {
            a.nome = format!("{nome} {}", i + 1);
        }
    }
}

fn trilhas(n: &Nucleo, d: &mut dyn Demux) {
    let todas = d.trilhas();
    let mut audios: Vec<Audio> = todas
        .iter()
        .filter(|t| t.codec.eh_som())
        .map(|t| Audio {
            id: t.id,
            nome: t.nome.clone(),
        })
        .collect();
    numerar(&mut audios, "Áudio");
    let escolhido = n.mudar(|i| {
        i.tem_video = n.com_tela && todas.iter().any(|t| t.codec.eh_video());
        i.alcancando &= i.tem_video;
        // Sem escolha: português, se houver; senão o primeiro.
        if i.audio_atual.is_none_or(|id| !audios.iter().any(|a| a.id == id)) {
            i.audio_atual = audios
                .iter()
                .find(|a| a.nome.starts_with("Português"))
                .or(audios.first())
                .map(|a| a.id);
        }
        i.audios = audios;
        i.audio_atual
    });
    if let Some(id) = escolhido {
        d.escolher_audio(id);
    }
}

struct Video<'a> {
    n: &'a Nucleo,
    tela: &'a Arc<Tela>,
    decod: Option<decod::Video>,
    prontos: VecDeque<Quadro>,
    pendente: Option<Pacote>,
    ultimo: Option<Quadro>,
    serie: u64,
    versao: u32,
    esperar_chave: bool,
    drenando: bool,
    acabou: bool,
    acordado: bool,
    /// Erros seguidos do decodificador, sem nenhum quadro no meio.
    falhas: u32,
}

/// Depois disto, o defeito não é de um quadro ou outro.
const MAXIMO_FALHAS: u32 = 12;

impl<'a> Video<'a> {
    fn novo(n: &'a Nucleo, tela: &'a Arc<Tela>) -> Self {
        Self {
            n,
            tela,
            decod: None,
            prontos: VecDeque::new(),
            pendente: None,
            ultimo: None,
            serie: 0,
            versao: 0,
            esperar_chave: true,
            drenando: false,
            acabou: false,
            acordado: false,
            falhas: 0,
        }
    }

    /// Quadro estragado: recomeça no próximo quadro-chave.
    fn falhou(&mut self) {
        self.decod = None;
        self.esperar_chave = true;
        self.falhas += 1;
        if self.falhas == MAXIMO_FALHAS {
            self.falhas = 0;
            self.recusar("o Windows não conseguiu decodificar a imagem deste vídeo".into());
        }
    }

    /// Passa para a próxima fonte.
    fn recusar(&self, motivo: String) {
        self.n.mudar(|i| i.recusada = Some(motivo));
        self.n.espaco.notify_all();
        self.n.esperar(200);
    }

    fn rodar(mut self) {
        decod::iniciar_thread();
        while self.n.vivo() {
            let (serie, andando) = {
                let i = self.n.trancar();
                (i.serie, i.andando())
            };
            self.manter_acordado(andando);
            if serie != self.serie {
                self.recomecar(serie);
            }
            if self.versao != self.tela.versao()
                && let Some(q) = &self.ultimo
            {
                self.versao = self.tela.versao();
                _ = self.tela.mostrar(q, || self.n.vivo());
            }
            if self.prontos.len() < PRONTOS && !self.acabou && self.decodificar() {
                continue;
            }
            self.apresentar(andando);
        }
        self.manter_acordado(false);
    }

    fn manter_acordado(&mut self, sim: bool) {
        if sim != self.acordado {
            self.acordado = sim;
            let extra = if sim {
                ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
            } else {
                Default::default()
            };
            // SAFETY: só pede ao Windows para não apagar a tela enquanto esta thread toca.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | extra) };
        }
    }

    fn recomecar(&mut self, serie: u64) {
        self.serie = serie;
        self.prontos.clear();
        self.pendente = None;
        if let Some(d) = &self.decod {
            d.limpar();
        }
        self.esperar_chave = true;
        self.drenando = false;
        self.acabou = false;
    }

    /// Um passo de decodificação. `false` quando não há o que fazer agora.
    fn decodificar(&mut self) -> bool {
        if let Some(d) = &mut self.decod {
            match d.receber() {
                Ok(Some(q)) => {
                    self.falhas = 0;
                    self.prontos.push_back(q);
                    return true;
                }
                Ok(None) if self.drenando => {
                    self.acabou = true;
                    return true;
                }
                Ok(None) => {}
                Err(_) => self.falhou(),
            }
        }
        let p = match self.pendente.take().or_else(|| self.n.retirar(true, self.serie)) {
            Some(p) => p,
            None => {
                let (fim, tem_video) = {
                    let i = self.n.trancar();
                    (i.fim && i.serie == self.serie && i.video.is_empty(), i.tem_video)
                };
                if fim && tem_video && !self.drenando {
                    if let Some(d) = &self.decod {
                        d.drenar();
                    }
                    self.drenando = true;
                    self.acabou = self.decod.is_none();
                    return true;
                }
                return false;
            }
        };
        if self.esperar_chave && !p.chave {
            return true;
        }
        self.esperar_chave = false;
        if self.decod.as_ref().is_none_or(|d| d.trilha.codec != p.trilha.codec) {
            match decod::Video::novo(&p.trilha, self.tela) {
                Ok(d) => self.decod = Some(d),
                Err(_) => {
                    self.recusar(format!(
                        "o Windows não tem o decodificador de vídeo {} instalado",
                        p.trilha.codec.nome()
                    ));
                    return true;
                }
            }
        }
        match self.decod.as_mut().unwrap().enviar(&p) {
            Ok(true) => {}
            Ok(false) => self.pendente = Some(p),
            Err(_) => self.falhou(),
        }
        true
    }

    fn apresentar(&mut self, andando: bool) {
        let Some(q) = self.prontos.front() else {
            if self.acabou {
                self.n.mudar(|i| {
                    if i.serie == self.serie && i.fase_geral == Fase::Tocando {
                        i.fase_geral = Fase::Fim;
                    }
                });
            } else if andando {
                // Acabaram os quadros: para o relógio até a rede encher de novo.
                self.n.mudar(|i| {
                    if i.tem_video && !i.fim && i.serie == self.serie && i.video.is_empty() {
                        i.faltou();
                    }
                });
            }
            self.n.esperar(500);
            return;
        };
        let (agora, velocidade) = {
            let mut i = self.n.trancar();
            if i.serie != self.serie {
                return;
            }
            if i.relogio.base.is_none() {
                i.relogio.fixar(Some(q.pts));
                i.atualizar_relogio();
            }
            (i.relogio.agora(), i.relogio.velocidade)
        };
        let falta = q.pts - agora;
        // Atrasado e já existe um mais novo: pula este.
        if falta < -SEGUNDO / 25 && self.prontos.len() > 1 {
            self.prontos.pop_front();
            if andando {
                self.n.trancar().perdidos += 1;
            }
            return;
        }
        // Chegou ao ponto pedido (ou só resta este quadro): o som pode começar.
        if self.n.trancar().alcancando && (falta >= -SEGUNDO / 25 || self.acabou) {
            self.n.mudar(|i| i.alcancando &= i.serie != self.serie);
            return;
        }
        if falta < -SEGUNDO / 25 && !self.acabou && self.n.trancar().alcancando {
            self.n.esperar(20);
            return;
        }
        if falta > SEGUNDO / 500 {
            if andando {
                let espera = (falta as f64 / velocidade) as Tempo;
                thread::sleep(Duration::from_nanos((espera.min(SEGUNDO / 25) * 100) as u64));
            } else {
                self.n.esperar(500);
            }
            return;
        }
        let q = self.prontos.pop_front().unwrap();
        self.versao = self.tela.versao();
        if self.tela.mostrar(&q, || self.n.vivo()).is_ok() {
            let mudou = {
                let mut i = self.n.trancar();
                i.quadros += 1;
                let r = q.formato.recorte;
                i.imagem = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
                i.serie == self.serie && i.acertar_texto(q.pts)
            };
            if mudou && self.n.vivo() {
                (self.n.avisar)();
            }
        } else {
            thread::sleep(Duration::from_millis(10));
        }
        self.ultimo = Some(q);
    }
}

const PAUSA_SOM: Duration = Duration::from_millis(60);

fn tocar_som(n: &Nucleo) {
    decod::iniciar_thread();
    let mut placa: Option<Placa> = None;
    let mut sem_placa: Option<Instant> = None;
    let mut saida: Option<String> = None;
    let mut dec: Option<decod::Audio> = None;
    let mut sem_decod: Option<Arc<Trilha>> = None;
    let mut som = Som::default();
    let mut ritmo = Ritmo::default();
    let mut lido = 0;
    let mut serie = 0;
    while n.vivo() {
        let (nova, andando, tem_video, agora, velocidade) = {
            let mut i = n.trancar();
            if !i.tem_video
                && !i.carregando
                && i.relogio.base.is_none()
                && let Some(t) = i.audio.front().map(|p| p.pts)
            {
                i.relogio.fixar(Some(t));
                i.atualizar_relogio();
            }
            (
                i.serie,
                i.andando(),
                i.tem_video,
                i.relogio.agora(),
                i.relogio.velocidade,
            )
        };
        if nova != serie {
            serie = nova;
            som.dados.clear();
            ritmo.limpar();
            lido = 0;
            if let Some(d) = &mut dec {
                d.limpar();
            }
            if let Some(p) = &mut placa {
                p.esvaziar();
            }
        }
        if !andando {
            if let Some(p) = &mut placa {
                p.pausar();
            }
            n.esperar(500);
            continue;
        }
        {
            let s = trancar(&n.saida);
            if *s != saida {
                saida.clone_from(&s);
                // A nova não espera pelo erro da outra.
                (placa, sem_placa) = (None, None);
            }
        }
        if placa.as_mut().is_some_and(Placa::trocou) {
            placa = None;
        }
        if lido >= som.dados.len() {
            let Some(p) = n.retirar(false, serie) else {
                let tocando = placa.as_ref().and_then(|p| p.atraso().ok()).unwrap_or(0) > SEGUNDO / 20;
                if !tem_video && !tocando {
                    n.mudar(|i| {
                        if i.serie == serie && i.audio.is_empty() {
                            if i.fim { i.fase_geral = Fase::Fim } else { i.faltou() }
                        }
                    });
                }
                thread::sleep(PAUSA_SOM);
                continue;
            };
            lido = 0;
            som.dados.clear();
            if sem_decod.as_ref().is_some_and(|t| t.codec == p.trilha.codec) {
                esperar_vez(n, serie, p.pts);
                continue;
            }
            if dec.as_ref().is_none_or(|d| *d.trilha != *p.trilha) {
                match decod::Audio::novo(&p.trilha) {
                    Ok(d) => dec = Some(d),
                    Err(_) => {
                        dec = None;
                        let nome = p.trilha.codec.nome();
                        sem_decod = Some(Arc::clone(&p.trilha));
                        n.mudar(|i| i.aviso = format!("Sem som: o Windows não tem o decodificador {nome} instalado."));
                        continue;
                    }
                }
            }
            if dec.as_mut().unwrap().decodificar(&p, &mut som).is_err() {
                dec = None;
                som.dados.clear();
            }
            if !som.dados.is_empty() && velocidade != 1.0 {
                ritmo.passar(&mut som, velocidade);
            }
            if som.dados.is_empty() {
                continue;
            }
        }
        let serve = placa
            .as_ref()
            .is_some_and(|p| (p.taxa, p.canais) == (som.taxa, som.canais));
        if !serve {
            placa = None;
            if sem_placa.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                placa = Placa::abrir(som.taxa, som.canais, saida.as_deref()).ok();
                sem_placa = placa.is_none().then(Instant::now);
            }
            if placa.is_none() {
                // Computador sem saída de som: o vídeo segue mudo.
                esperar_vez(n, serie, som.pts);
                som.dados.clear();
                continue;
            }
        }
        let p = placa.as_mut().unwrap();
        p.volume(f32::from_bits(n.volume.load(Relaxed)));
        match escrever(p, &som, &mut lido, agora, velocidade) {
            // Coube tudo: já decodifica o próximo.
            Ok(true) => {}
            Ok(false) => {
                acertar_relogio(n, p, tempo_de(&som, lido, velocidade), velocidade);
                thread::sleep(PAUSA_SOM);
            }
            Err(_) => placa = None,
        }
    }
}

/// Descarta som no ritmo do vídeo, quando não há como tocá-lo.
fn esperar_vez(n: &Nucleo, serie: u64, pts: Tempo) {
    while n.vivo() {
        let i = n.trancar();
        if i.serie != serie || pts <= i.relogio.agora() + SEGUNDO {
            return;
        }
        drop(i);
        n.esperar(200);
    }
}

/// Tempo do vídeo na amostra `lido`.
fn tempo_de(som: &Som, lido: usize, velocidade: f64) -> Tempo {
    let segundos = (lido / som.canais as usize) as f64 / f64::from(som.taxa);
    som.pts + (segundos * velocidade * SEGUNDO as f64) as Tempo
}

fn acertar_relogio(n: &Nucleo, p: &Placa, fim_escrito: Tempo, velocidade: f64) {
    if let Ok(atraso) = p.atraso() {
        let mut i = n.trancar();
        if i.andando() && i.relogio.velocidade == velocidade {
            i.relogio.ajustar(fim_escrito - (atraso as f64 * velocidade) as Tempo);
        }
    }
}

/// Escreve o que couber. `true` quando o trecho terminou.
fn escrever(p: &mut Placa, som: &Som, lido: &mut usize, agora: Tempo, velocidade: f64) -> windows_core::Result<bool> {
    let canais = som.canais as usize;
    let quadros = |t: Tempo| (t * Tempo::from(som.taxa) / SEGUNDO) as usize;
    let pts = tempo_de(som, *lido, velocidade);
    // Em tempo de quem ouve, não do vídeo.
    let diferenca = ((pts - agora) as f64 / velocidade) as Tempo - p.atraso()?;
    let livre = p.livre()?;
    if diferenca > SEGUNDO / 16 {
        // Buraco na transmissão, ou som que começa depois do vídeo.
        let n = quadros(diferenca).min(livre);
        p.escrever(&[], n)?;
        p.tocar()?;
        return Ok(false);
    }
    if diferenca < -SEGUNDO / 16 {
        *lido += (quadros(-diferenca) * canais).min(som.dados.len() - *lido);
        return Ok(*lido >= som.dados.len());
    }
    let n = livre.min((som.dados.len() - *lido) / canais);
    p.escrever(&som.dados[*lido..*lido + n * canais], 0)?;
    *lido += n * canais;
    if *lido < som.dados.len() || livre - n < 64 {
        p.tocar()?;
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn falas_de_fora_do_video() {
        let fala = |a: i64, b: i64, t: &str| Fala {
            inicio: a * SEGUNDO,
            fim: b * SEGUNDO,
            texto: t.into(),
        };
        let mut i = Interno {
            externa: Some(("x.srt".into(), vec![fala(1, 5, "a"), fala(2, 3, "b"), fala(9, 10, "c")])),
            legenda: Some(EXTERNA),
            ..Interno::default()
        };
        i.somar_externa();
        i.somar_externa();
        assert_eq!(i.legendas.len(), 1);
        assert!(i.acertar_texto(2 * SEGUNDO) && i.texto == "a\nb");
        assert!(i.acertar_texto(4 * SEGUNDO) && i.texto == "a");
        // Voltar funciona: as falas não são gastas.
        assert!(i.acertar_texto(6 * SEGUNDO) && i.texto.is_empty());
        i.atraso = 5 * SEGUNDO;
        assert!(i.acertar_texto(14 * SEGUNDO) && i.texto == "c");
    }
}
