//! Matroska e WebM.

use super::legenda::{self, Fala};
use super::ts::idioma;
use super::{Codec, Demux, Pacote, SEGUNDO, Tempo, Trilha, quadros};
use crate::rede::{Arquivo, falha};
use matroska_demuxer::{DemuxError, Frame, MatroskaFile, TrackType};
use std::io;
use std::sync::Arc;

struct Faixa {
    numero: u64,
    trilha: Arc<Trilha>,
    nal: usize,
    /// Duração de um quadro de som, em nanossegundos.
    dura: u64,
    /// Marca do último bloco e quantos quadros já saíram dele.
    bloco: (u64, u64),
}

struct Texto {
    numero: u64,
    nome: String,
    ass: bool,
}

pub struct Mkv {
    arquivo: MatroskaFile<Arquivo>,
    faixas: Vec<Faixa>,
    audio: Option<u32>,
    textos: Vec<Texto>,
    legenda: Option<u32>,
    falas: Vec<Fala>,
    /// Nanossegundos por unidade de tempo do arquivo.
    escala: u64,
    quadro: Frame,
    /// Onde há quadros-chave, segundo o índice, na unidade de tempo do arquivo.
    chaves: Vec<u64>,
}

impl Mkv {
    pub fn abrir(arquivo: Arquivo) -> io::Result<Self> {
        let arquivo = MatroskaFile::open(arquivo).map_err(defeito)?;
        let mut chaves: Vec<u64> = arquivo.cue_times().collect();
        chaves.sort_unstable();
        let mut faixas = Vec::new();
        let mut textos = Vec::new();
        for t in arquivo.tracks() {
            let texto = match t.codec_id() {
                "S_TEXT/UTF8" | "S_TEXT/ASCII" | "S_TEXT/WEBVTT" => Some(false),
                "S_TEXT/ASS" | "S_TEXT/SSA" | "S_ASS" | "S_SSA" => Some(true),
                _ => None,
            };
            if let Some(ass) = texto {
                let lingua = t
                    .language_bcp47()
                    .or(t.language())
                    .map(|l| idioma(l.as_bytes()))
                    .unwrap_or_default();
                let nome = t.name().unwrap_or("").trim();
                textos.push(Texto {
                    numero: t.track_number().get(),
                    nome: match (lingua.is_empty(), nome.is_empty()) {
                        (false, false) if !nome.contains(&lingua) => format!("{lingua} · {nome}"),
                        (false, true) => lingua,
                        _ => nome.to_string(),
                    },
                    ass,
                });
                continue;
            }
            let privado = t.codec_private().unwrap_or(&[]);
            let (codec, config, nal) = match t.codec_id() {
                "V_MPEG4/ISO/AVC" => match quadros::avcc(privado) {
                    Some((c, n)) => (Codec::H264, c, n),
                    None => continue,
                },
                "V_MPEGH/ISO/HEVC" => match quadros::hvcc(privado) {
                    Some((c, n)) => (Codec::Hevc, c, n),
                    None => continue,
                },
                "V_AV1" => (Codec::Av1, Vec::new(), 0),
                "V_VP9" => (Codec::Vp9, Vec::new(), 0),
                "V_MPEG2" => (Codec::Mpeg2, Vec::new(), 0),
                "A_MPEG/L3" | "A_MPEG/L2" => (Codec::Mp3, Vec::new(), 0),
                "A_AC3" => (Codec::Ac3, Vec::new(), 0),
                "A_EAC3" => (Codec::Eac3, Vec::new(), 0),
                "A_TRUEHD" => (Codec::TrueHd, Vec::new(), 0),
                "A_OPUS" => (Codec::Opus, privado.to_vec(), 0),
                c if c.starts_with("A_DTS") => (Codec::Dts, Vec::new(), 0),
                c if c.starts_with("A_AAC") => (Codec::Aac, privado.to_vec(), 0),
                _ => continue,
            };
            let numero = t.track_number().get();
            let mut trilha = Trilha {
                config,
                nome: t
                    .name()
                    .map_or_else(|| idioma(t.language().unwrap_or("eng").as_bytes()), str::to_string),
                ..Trilha::nova(numero as u32, codec)
            };
            match (t.track_type(), t.video(), t.audio()) {
                (TrackType::Video, Some(v), _) => {
                    trilha.largura = v.pixel_width().get() as u32;
                    trilha.altura = v.pixel_height().get() as u32;
                }
                (TrackType::Audio, _, Some(a)) => {
                    (trilha.taxa, trilha.canais) = quadros::config_aac(&trilha.config)
                        .filter(|_| codec == Codec::Aac)
                        .unwrap_or((a.sampling_frequency() as u32, a.channels().get() as u32));
                }
                _ => continue,
            }
            faixas.push(Faixa {
                numero,
                dura: t.default_duration().map(|d| d.get()).unwrap_or_else(|| {
                    let amostras = match codec {
                        Codec::Aac => 1024,
                        Codec::Mp3 => 1152,
                        Codec::Ac3 | Codec::Eac3 => 1536,
                        Codec::Opus => 960,
                        Codec::Dts => 512,
                        Codec::TrueHd => 40 * u64::from(trilha.taxa / 44_100).max(1),
                        _ => 0,
                    };
                    amostras * 1_000_000_000 / u64::from(trilha.taxa.max(1))
                }),
                bloco: (u64::MAX, 0),
                trilha: Arc::new(trilha),
                nal,
            });
        }
        if faixas.is_empty() {
            return Err(falha("nenhum formato conhecido neste MKV"));
        }
        let escala = arquivo.info().timestamp_scale().get();
        Ok(Self {
            arquivo,
            faixas,
            audio: None,
            textos,
            legenda: None,
            falas: Vec::new(),
            escala,
            quadro: Frame::default(),
            chaves,
        })
    }
}

/// Os motivos da biblioteca vêm em inglês; os da rede já vêm explicados.
fn defeito(e: DemuxError) -> io::Error {
    match e {
        DemuxError::IoError(e) if e.kind() != io::ErrorKind::UnexpectedEof => e,
        _ => falha("arquivo MKV com defeito"),
    }
}

impl Demux for Mkv {
    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        self.faixas.iter().map(|f| Arc::clone(&f.trilha)).collect()
    }

    fn proximo(&mut self) -> io::Result<Option<Pacote>> {
        while self.arquivo.next_frame(&mut self.quadro).map_err(defeito)? {
            if self.legenda.is_some_and(|l| u64::from(l) == self.quadro.track)
                && let Some(t) = self.textos.iter().find(|t| t.numero == self.quadro.track)
            {
                let texto = legenda::do_mkv(&self.quadro.data, t.ass);
                let tempo = |u: u64| (u.saturating_mul(self.escala) / 100) as Tempo;
                let inicio = tempo(self.quadro.timestamp);
                if !texto.is_empty() {
                    self.falas.push(Fala {
                        inicio,
                        fim: inicio + self.quadro.duration.map_or(4 * SEGUNDO, tempo),
                        texto,
                    });
                }
                continue;
            }
            let Some(f) = self.faixas.iter_mut().find(|f| f.numero == self.quadro.track) else {
                continue;
            };
            if !f.trilha.codec.eh_video() && self.audio.is_some_and(|a| a != f.trilha.id) {
                continue;
            }
            // Vários quadros de som no mesmo bloco chegam todos com o horário do primeiro.
            f.bloco = if f.bloco.0 == self.quadro.timestamp {
                (f.bloco.0, f.bloco.1 + 1)
            } else {
                (self.quadro.timestamp, 0)
            };
            let adianta = if f.trilha.codec.eh_video() {
                0
            } else {
                (f.bloco.1.saturating_mul(f.dura) / 100) as Tempo
            };
            let mut dados = std::mem::take(&mut self.quadro.data);
            if f.nal > 0 {
                dados = quadros::para_annexb(&dados, f.nal, &[]);
            }
            let chave = self
                .quadro
                .is_keyframe
                .unwrap_or_else(|| quadros::eh_chave(f.trilha.codec, &dados));
            if chave && f.nal > 0 {
                dados.splice(0..0, f.trilha.config.iter().copied());
            }
            return Ok(Some(Pacote {
                trilha: Arc::clone(&f.trilha),
                pts: (self.quadro.timestamp.saturating_mul(self.escala) / 100) as Tempo + adianta,
                chave,
                dados,
            }));
        }
        Ok(None)
    }

    fn buscar(&mut self, t: Tempo) -> io::Result<bool> {
        self.faixas.iter_mut().for_each(|f| f.bloco = (u64::MAX, 0));
        let t = (t.max(0) as u64).saturating_mul(100) / self.escala;
        // Do quadro-chave anterior: começar no meio deixaria a imagem parada até o próximo.
        let i = self.chaves.partition_point(|c| *c <= t);
        let de = i.checked_sub(1).map_or(t, |i| self.chaves[i]);
        self.arquivo.seek(de).map_err(defeito)?;
        Ok(true)
    }

    fn duracao(&self) -> Option<Tempo> {
        let unidades = self.arquivo.info().duration()?;
        Some((unidades * self.escala as f64 / 1e9 * SEGUNDO as f64) as Tempo)
    }

    fn escolher_audio(&mut self, id: u32) {
        self.audio = Some(id);
    }

    fn legendas(&self) -> Vec<(u32, String)> {
        self.textos.iter().map(|t| (t.numero as u32, t.nome.clone())).collect()
    }

    fn escolher_legenda(&mut self, id: Option<u32>) -> bool {
        self.legenda = id;
        id.is_some()
    }

    fn falas(&mut self) -> Vec<Fala> {
        std::mem::take(&mut self.falas)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn legenda_dentro_do_video() {
        let mut m = Mkv::abrir(Arquivo::da_memoria(include_bytes!("../../tests/dados/legenda.mkv"))).unwrap();
        let legendas = m.legendas();
        assert_eq!(
            legendas.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(),
            ["Português", "Inglês · Completa"]
        );
        assert!(m.escolher_legenda(Some(legendas[0].0)));
        let ler = |m: &mut Mkv| {
            let (mut falas, mut quadros) = (Vec::new(), 0);
            while let Some(p) = m.proximo().unwrap() {
                assert!(p.trilha.codec != Codec::Texto);
                quadros += usize::from(p.trilha.codec.eh_video());
                falas.append(&mut m.falas());
            }
            falas.append(&mut m.falas());
            (falas, quadros)
        };
        let (falas, quadros) = ler(&mut m);
        assert_eq!(quadros, 40);
        assert_eq!(falas.len(), 2);
        let perto = |t: Tempo, s: f64| (t as f64 / SEGUNDO as f64 - s).abs() < 0.03;
        assert_eq!(
            (falas[0].texto.as_str(), falas[1].texto.as_str()),
            ("Olá & bom dia", "Segunda\nlinha")
        );
        assert!(perto(falas[0].inicio, 0.5) && perto(falas[0].fim, 1.5) && perto(falas[1].inicio, 2.0));
        // A segunda legenda está em ASS.
        assert!(m.buscar(0).unwrap());
        m.escolher_legenda(Some(legendas[1].0));
        assert_eq!(ler(&mut m).0[1].texto, "Segunda\nlinha");
    }
}
