//! Áudio puro, sem contêiner: rádios em AAC (ADTS) ou MP3.

use super::{Codec, Demux, Pacote, SEGUNDO, Tempo, Trilha, quadros};
use crate::rede::falha;
use std::io::{self, Read};
use std::sync::Arc;

pub struct Es {
    corpo: Box<dyn Read + Send>,
    codec: Codec,
    /// Uma rádio não acaba: o fim da conexão é uma queda.
    ao_vivo: bool,
    dados: Vec<u8>,
    pos: usize,
    tempo: Tempo,
    trilha: Option<Arc<Trilha>>,
}

impl Es {
    pub fn novo(corpo: Box<dyn Read + Send>, codec: Codec, ao_vivo: bool) -> Self {
        Self {
            corpo,
            codec,
            ao_vivo,
            dados: Vec::new(),
            pos: 0,
            tempo: 0,
            trilha: None,
        }
    }
}

/// Dois quadros seguidos do mesmo tipo: evita confundir ruído com áudio.
pub fn detectar(b: &[u8]) -> Option<Codec> {
    [Codec::Aac, Codec::Mp3, Codec::Ac3].into_iter().find(|&c| {
        (0..b.len().min(4096)).any(|i| {
            quadros::ler(c, &b[i..])
                .and_then(|q| b.get(i + q.tamanho..))
                .is_some_and(|resto| quadros::ler(c, resto).is_some())
        })
    })
}

/// Som sem contêiner nos pedaços do HLS: a marca de tempo vem em uma etiqueta ID3 no começo.
/// O tempo dos quadros conta a partir dela.
pub fn segmento(mut b: &[u8]) -> (Option<Tempo>, Vec<Pacote>) {
    const MARCA: &[u8] = b"com.apple.streaming.transportStreamTimestamp\0";
    let mut inicio = None;
    while b.starts_with(b"ID3") && b.len() > 10 {
        let n = b[6..10].iter().fold(0, |n, x| n << 7 | usize::from(x & 127)) + 10;
        let etiqueta = &b[..n.min(b.len())];
        if let Some(p) = etiqueta.windows(MARCA.len()).position(|j| j == MARCA)
            && let Some(v) = etiqueta.get(p + MARCA.len()..p + MARCA.len() + 8)
        {
            let v = v.iter().fold(0u64, |v, x| v << 8 | u64::from(*x));
            inicio = Some((v & 0x1_FFFF_FFFF) as Tempo * 1000 / 9);
        }
        b = &b[etiqueta.len()..];
    }
    let mut quadros = Vec::new();
    if let Some(c) = detectar(b) {
        let mut es = Es::novo(Box::new(io::Cursor::new(b.to_vec())), c, false);
        while let Ok(Some(p)) = es.proximo() {
            quadros.push(p);
        }
    }
    (inicio, quadros)
}

impl Demux for Es {
    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        vec![
            self.trilha
                .clone()
                .unwrap_or_else(|| Arc::new(Trilha::nova(0, self.codec))),
        ]
    }

    fn proximo(&mut self) -> io::Result<Option<Pacote>> {
        loop {
            while self.dados.len() - self.pos >= 9 {
                let Some(q) = quadros::ler(self.codec, &self.dados[self.pos..]) else {
                    self.pos += 1;
                    continue;
                };
                let Some(quadro) = self.dados.get(self.pos + q.cabecalho..self.pos + q.tamanho) else {
                    break;
                };
                if q.amostras == 0 {
                    self.pos += q.tamanho;
                    continue;
                }
                let trilha = self.trilha.get_or_insert_with(|| {
                    Arc::new(Trilha {
                        config: if self.codec == Codec::Aac {
                            q.config.to_vec()
                        } else {
                            Vec::new()
                        },
                        taxa: q.taxa,
                        canais: q.canais,
                        ..Trilha::nova(0, self.codec)
                    })
                });
                let p = Pacote {
                    trilha: Arc::clone(trilha),
                    pts: self.tempo,
                    chave: true,
                    dados: quadro.to_vec(),
                };
                self.tempo += i64::from(q.amostras) * SEGUNDO / i64::from(q.taxa);
                self.pos += q.tamanho;
                return Ok(Some(p));
            }
            self.dados.drain(..self.pos);
            self.pos = 0;
            let antes = self.dados.len();
            self.dados.resize(antes + 8192, 0);
            let n = self.corpo.read(&mut self.dados[antes..])?;
            self.dados.truncate(antes + n);
            if n == 0 {
                if self.ao_vivo {
                    return Err(falha("a rádio parou de transmitir"));
                }
                return Ok(None);
            }
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn pedaco_com_marca_de_tempo() {
        // Dois quadros AAC de 16 bytes, 48 kHz, estéreo.
        let quadro = [0xFF, 0xF1, 0x4C, 0x80, 0x02, 0x1F, 0xFC, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        let mut b = b"ID3\x04\0\0\0\0\0\x3fPRIV\0\0\0\x35\0\0com.apple.streaming.transportStreamTimestamp\0".to_vec();
        b.extend(90_000u64.to_be_bytes());
        b.extend(quadro);
        b.extend(quadro);
        let (inicio, v) = segmento(&b);
        assert_eq!(inicio, Some(SEGUNDO));
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].pts, v[1].pts), (0, 1024 * SEGUNDO / 48_000));
        assert_eq!(v[0].dados.len(), 9);
    }
}
