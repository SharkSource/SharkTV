//! Player: abre a fonte, separa vídeo e áudio, decodifica na GPU e mantém os dois juntos.

mod antena;
mod audio;
mod cinema;
mod decod;
mod dolby;
mod es;
#[cfg(test)]
pub(crate) mod estragados;
mod fonte;
mod gravacao;
mod gravador;
mod hls;
mod legenda;
mod mkv;
mod mp4;
mod quadros;
mod ritmo;
mod sessao;
mod tela;
mod ts;

pub use audio::{Saida, saidas};
pub use gravacao::{Gravacao, Gravar, Situacao};
pub use legenda::Fala;
pub use sessao::{Audio, EXTERNA, Estado, Fase, Pedido, Player};
pub use tela::Tela;

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

/// Falas de um arquivo SRT ou WebVTT inteiro, em ordem.
pub fn ler_falas(texto: &str) -> Vec<Fala> {
    let mut v = legenda::do_vtt(texto, 0, 0);
    v.sort_by_key(|f| f.inicio);
    v
}

/// Pilha das threads do player. O som Dolby usa bem mais de 512 KB sem otimizar; o Windows só
/// reserva o espaço e gasta memória conforme o uso.
const PILHA: usize = 4 * 1024 * 1024;
/// Tempo do player em unidades de 100 ns, as mesmas do Media Foundation.
pub type Tempo = i64;
pub const SEGUNDO: Tempo = 10_000_000;
/// O que se diz quando um arquivo quebra a leitura.
const DEFEITO: &str = "o vídeo está com defeito";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Vp9,
    Mpeg2,
    Aac,
    Ac3,
    Eac3,
    Dts,
    TrueHd,
    Mp3,
    Opus,
    /// Legenda; não passa por decodificador.
    Texto,
}

impl Codec {
    pub fn eh_video(self) -> bool {
        matches!(self, Self::H264 | Self::Hevc | Self::Av1 | Self::Vp9 | Self::Mpeg2)
    }

    pub fn eh_som(self) -> bool {
        !self.eh_video() && self != Self::Texto
    }

    pub fn nome(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
            Self::Vp9 => "VP9",
            Self::Mpeg2 => "MPEG-2",
            Self::Aac => "AAC",
            Self::Ac3 => "AC-3",
            Self::Eac3 => "E-AC-3",
            Self::Dts => "DTS",
            Self::TrueHd => "TrueHD",
            Self::Mp3 => "MP3",
            Self::Opus => "Opus",
            Self::Texto => "legenda",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trilha {
    pub id: u32,
    pub codec: Codec,
    /// Cabeçalhos: SPS/PPS com início 00 00 00 01, ou o AudioSpecificConfig do AAC.
    pub config: Vec<u8>,
    pub largura: u32,
    pub altura: u32,
    pub taxa: u32,
    pub canais: u32,
    pub nome: String,
}

impl Trilha {
    fn nova(id: u32, codec: Codec) -> Self {
        Self {
            id,
            codec,
            config: Vec::new(),
            largura: 0,
            altura: 0,
            taxa: 0,
            canais: 0,
            nome: String::new(),
        }
    }
}

/// Um quadro comprimido.
#[derive(Clone, Debug)]
pub struct Pacote {
    pub trilha: Arc<Trilha>,
    pub pts: Tempo,
    pub chave: bool,
    pub dados: Vec<u8>,
}

pub(crate) trait Demux: Send {
    /// Trilhas já conhecidas; em TS elas aparecem com os primeiros pacotes.
    fn trilhas(&self) -> Vec<Arc<Trilha>>;
    /// `None` é o fim do vídeo.
    fn proximo(&mut self) -> io::Result<Option<Pacote>>;
    /// Vai para o quadro-chave anterior a `t`. `false` se a fonte não permite.
    fn buscar(&mut self, _t: Tempo) -> io::Result<bool> {
        Ok(false)
    }
    fn duracao(&self) -> Option<Tempo> {
        None
    }
    /// Quanto já está pronto à frente da tela, informado antes de cada leitura.
    fn folga(&mut self, _t: Tempo) {}
    /// `true` uma vez, quando a fonte precisa ser relida do ponto que está na tela.
    fn reler(&mut self) -> bool {
        false
    }
    /// Trilha de áudio que será tocada; as outras podem ser descartadas na leitura.
    fn escolher_audio(&mut self, _id: u32) {}
    /// Número e nome das legendas em texto.
    fn legendas(&self) -> Vec<(u32, String)> {
        Vec::new()
    }
    /// Legenda que será lida. `true` quando é preciso reler do ponto atual para ela aparecer.
    fn escolher_legenda(&mut self, _id: Option<u32>) -> bool {
        false
    }
    /// De onde vem um canal que pode ser pausado e revisto.
    fn antena(&self) -> Option<Arc<antena::Antena>> {
        None
    }
    /// Falas lidas desde a última chamada.
    fn falas(&mut self) -> Vec<Fala> {
        Vec::new()
    }
}

/// Emenda marcas de tempo que voltam ao zero ou saltam no meio da transmissão.
///
/// Cada trecho com numeração própria é uma época. Vídeo e som passam de uma para a
/// outra em momentos diferentes, porque chegam com segundos de distância.
#[derive(Default)]
pub(crate) struct Continuo {
    epocas: VecDeque<Epoca>,
    /// Quantas épocas antigas já foram descartadas.
    descartadas: usize,
    /// Época em uso por vídeo (0) e som (1).
    atual: [Option<usize>; 2],
    inicio: [Tempo; 2],
    /// A primeira marca depois de uma busca vale `inicio`, mesmo longe da outra.
    buscou: [bool; 2],
    maior: Tempo,
    forcar: [bool; 2],
}

#[derive(Clone, Copy)]
struct Epoca {
    comeco: Tempo,
    ultimo: [Option<Tempo>; 2],
    desloca: Tempo,
}

/// Salto maior que este é outra época, não atraso entre som e vídeo.
const SALTO: Tempo = 5 * SEGUNDO;
/// Volta do contador de 33 bits do MPEG-TS.
const VOLTA_TS: Tempo = (1 << 33) * 1000 / 9;

impl Continuo {
    /// A próxima marca de vídeo e a de som passam a valer estes tempos.
    pub fn reiniciar(&mut self, video: Tempo, audio: Tempo) {
        *self = Self {
            inicio: [video, audio],
            buscou: [true; 2],
            maior: video.min(audio),
            ..Self::default()
        };
    }

    pub fn descontinuidade(&mut self, video: bool, audio: bool) {
        for (c, sim) in [video, audio].into_iter().enumerate() {
            self.forcar[c] |= sim && self.atual[c].is_some();
        }
    }

    pub fn ajustar(&mut self, bruto: Tempo, circular: bool, video: bool) -> Tempo {
        let c = usize::from(!video);
        let perto = |alvo: Tempo| {
            let mut v = bruto;
            if circular {
                v += ((alvo - bruto) as f64 / VOLTA_TS as f64).round() as i64 * VOLTA_TS;
            }
            ((v - alvo).abs() <= SALTO).then_some(v)
        };
        let forcar = std::mem::take(&mut self.forcar[c]);
        let buscou = std::mem::take(&mut self.buscou[c]);
        let atual = self.atual[c].and_then(|i| i.checked_sub(self.descartadas));
        let mut achado = None;
        if let Some(i) = atual.filter(|_| !forcar) {
            // A anterior também serve: quadros chegam fora de ordem na emenda.
            achado = [Some(i), i.checked_sub(1)]
                .into_iter()
                .flatten()
                .find_map(|i| self.epocas[i].ultimo[c].and_then(&perto).map(|v| (i, v)));
        }
        if achado.is_none() {
            // Época que o outro já começou.
            achado = (atual.map_or(0, |i| i + 1)..self.epocas.len())
                .find_map(|i| perto(self.epocas[i].comeco).map(|v| (i, v)));
        }
        let (i, v) = achado.unwrap_or_else(|| {
            let saida = if self.epocas.is_empty() || buscou {
                self.inicio[c]
            } else {
                self.maior + SEGUNDO / 25
            };
            self.epocas.push_back(Epoca {
                comeco: bruto,
                ultimo: [None; 2],
                desloca: saida - bruto,
            });
            if self.epocas.len() > 6 {
                self.epocas.pop_front();
                self.descartadas += 1;
            }
            (self.epocas.len() - 1, bruto)
        });
        self.epocas[i].ultimo[c] = Some(v);
        self.atual[c] = self.atual[c].max(Some(i + self.descartadas));
        let saida = v + self.epocas[i].desloca;
        self.maior = self.maior.max(saida);
        saida
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn tempo_continuo() {
        let mut c = Continuo::default();
        assert_eq!(c.ajustar(100 * SEGUNDO, true, true), 0);
        assert_eq!(c.ajustar(101 * SEGUNDO, true, true), SEGUNDO);
        assert_eq!(c.ajustar(100 * SEGUNDO, true, false), 0);
        // Salto: a linha do tempo continua de onde estava.
        let depois = c.ajustar(5000 * SEGUNDO, true, true);
        assert_eq!(depois, SEGUNDO + SEGUNDO / 25);
        // O som ainda está no trecho anterior e depois passa para o mesmo trecho novo.
        assert_eq!(c.ajustar(101 * SEGUNDO, true, false), SEGUNDO);
        assert_eq!(c.ajustar(5000 * SEGUNDO, true, false), depois);
        // Volta do contador de 33 bits.
        c.reiniciar(0, 0);
        c.ajustar(VOLTA_TS - SEGUNDO, true, true);
        assert!((c.ajustar(SEGUNDO, true, true) - 2 * SEGUNDO).abs() < 100);
    }

    #[test]
    fn som_em_arquivo_separado() {
        // Um segmento inteiro de vídeo chega antes do primeiro som.
        let mut c = Continuo::default();
        for i in 0..=80 {
            c.ajustar(10 * SEGUNDO + i * SEGUNDO / 10, false, true);
        }
        assert_eq!(c.ajustar(10 * SEGUNDO, false, false), 0);
        // Emenda anunciada nas duas listas: os dois caem na mesma época.
        c.descontinuidade(true, false);
        let v = c.ajustar(0, false, true);
        c.descontinuidade(false, true);
        assert_eq!(c.ajustar(0, false, false), v);
        // Depois de avançar, cada um começa no seu segmento.
        c.reiniciar(6 * SEGUNDO, 4 * SEGUNDO);
        assert_eq!(c.ajustar(16 * SEGUNDO, false, true), 6 * SEGUNDO);
        assert_eq!(c.ajustar(14 * SEGUNDO, false, false), 4 * SEGUNDO);
        // Segmentos desencontrados: o som começa 8 s antes e chega inteiro primeiro.
        c.reiniciar(32 * SEGUNDO, 24 * SEGUNDO);
        for i in 0..=160 {
            c.ajustar(24 * SEGUNDO + i * SEGUNDO / 10, false, false);
        }
        assert_eq!(c.ajustar(32 * SEGUNDO, false, true), 32 * SEGUNDO);
        assert_eq!(c.ajustar(33 * SEGUNDO, false, true), 33 * SEGUNDO);
        assert_eq!(c.ajustar(41 * SEGUNDO, false, false), 41 * SEGUNDO);
    }
}
