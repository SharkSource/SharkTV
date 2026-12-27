//! Matroska e WebM.

use super::legenda::{self, Fala};
use super::ts::idioma;
use super::{Codec, Demux, Pacote, SEGUNDO, Tempo, Trilha, quadros};
use crate::rede::{Arquivo, falha};
use matroska_demuxer::{Frame, MatroskaFile, TrackType};
use std::io::{self, Read, Seek, SeekFrom};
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
    pub fn abrir(mut arquivo: Arquivo) -> io::Result<Self> {
        let chaves = indice(&mut arquivo).unwrap_or_default();
        arquivo.seek(SeekFrom::Start(0))?;
        let arquivo = MatroskaFile::open(arquivo).map_err(falha)?;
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

/// Número e tamanho do próximo elemento; o segundo é `None` quando não foi informado.
fn elemento(a: &mut impl Read) -> io::Result<(u32, Option<u64>)> {
    let mut numero = |tirar: bool| -> io::Result<(u64, u32)> {
        let mut b = [0; 1];
        a.read_exact(&mut b)?;
        let n = b[0].leading_zeros() + 1;
        if n > 8 {
            return Err(falha("índice estragado"));
        }
        let mut v = u64::from(if tirar { b[0] & (0xFFu16 >> n) as u8 } else { b[0] });
        for _ in 1..n {
            a.read_exact(&mut b)?;
            v = v << 8 | u64::from(b[0]);
        }
        Ok((v, n))
    };
    let id = numero(false)?.0 as u32;
    let (v, n) = numero(true)?;
    Ok((id, (v != (1 << (7 * n)) - 1).then_some(v)))
}

/// Filhos de um elemento já lido.
fn filhos(mut b: &[u8]) -> Vec<(u32, &[u8])> {
    let mut v = Vec::new();
    while let Ok((id, Some(n))) = elemento(&mut b) {
        let Some((corpo, resto)) = usize::try_from(n).ok().and_then(|n| b.split_at_checked(n)) else {
            break;
        };
        v.push((id, corpo));
        b = resto;
    }
    v
}

/// Os tempos do índice, que o `matroska-demuxer` lê mas não mostra.
fn indice(a: &mut Arquivo) -> io::Result<Vec<u64>> {
    const MAXIMO: u64 = 8 * 1024 * 1024;
    let ruim = || falha("sem índice");
    let numero = |b: &[u8]| b.iter().fold(0u64, |v, x| v << 8 | u64::from(*x));
    let (_, n) = elemento(a)?;
    a.seek(SeekFrom::Current(n.ok_or_else(ruim)? as i64))?;
    if elemento(a)?.0 != 0x1853_8067 {
        return Err(ruim());
    }
    let segmento = a.stream_position()?;
    let ler = |a: &mut Arquivo, n: Option<u64>| {
        let n = n.filter(|n| *n < MAXIMO).ok_or_else(ruim)?;
        let mut b = vec![0; n as usize];
        a.read_exact(&mut b).map(|()| b)
    };
    loop {
        let (id, n) = elemento(a)?;
        match id {
            // O sumário diz onde está o índice.
            0x114D_9B74 => {
                let b = ler(a, n)?;
                let onde = filhos(&b).iter().find_map(|(_, item)| {
                    let campos = filhos(item);
                    let campo = |id| campos.iter().find(|c| c.0 == id).map(|c| numero(c.1));
                    (campo(0x53AB) == Some(0x1C53_BB6B)).then(|| campo(0x53AC)).flatten()
                });
                a.seek(SeekFrom::Start(segmento + onde.ok_or_else(ruim)?))?;
            }
            0x1C53_BB6B => {
                let b = ler(a, n)?;
                let mut v: Vec<u64> = filhos(&b)
                    .iter()
                    .filter(|p| p.0 == 0xBB)
                    .filter_map(|p| filhos(p.1).iter().find(|c| c.0 == 0xB3).map(|c| numero(c.1)))
                    .collect();
                v.sort_unstable();
                v.dedup();
                return Ok(v);
            }
            // Já é o vídeo.
            0x1F43_B675 => return Err(ruim()),
            _ => _ = a.seek(SeekFrom::Current(n.ok_or_else(ruim)? as i64))?,
        }
    }
}

impl Demux for Mkv {
    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        self.faixas.iter().map(|f| Arc::clone(&f.trilha)).collect()
    }

    fn proximo(&mut self) -> io::Result<Option<Pacote>> {
        while self.arquivo.next_frame(&mut self.quadro).map_err(falha)? {
            if self.legenda.is_some_and(|l| u64::from(l) == self.quadro.track)
                && let Some(t) = self.textos.iter().find(|t| t.numero == self.quadro.track)
            {
                let texto = legenda::do_mkv(&self.quadro.data, t.ass);
                let tempo = |u: u64| (u * self.escala / 100) as Tempo;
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
                (f.bloco.1 * f.dura / 100) as Tempo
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
                pts: (self.quadro.timestamp * self.escala / 100) as Tempo + adianta,
                chave,
                dados,
            }));
        }
        Ok(None)
    }

    fn buscar(&mut self, t: Tempo) -> io::Result<bool> {
        self.faixas.iter_mut().for_each(|f| f.bloco = (u64::MAX, 0));
        let t = t.max(0) as u64 * 100 / self.escala;
        // Do quadro-chave anterior: começar no meio deixaria a imagem parada até o próximo.
        let i = self.chaves.partition_point(|c| *c <= t);
        let de = i.checked_sub(1).map_or(t, |i| self.chaves[i]);
        self.arquivo.seek(de).map_err(falha)?;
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
