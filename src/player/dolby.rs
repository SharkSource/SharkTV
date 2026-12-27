//! Som AC-3 e E-AC-3, decodificado em Rust.

use super::decod::Som;
use super::{Pacote, SEGUNDO, Trilha};
use oxideav_ac3::decoder::make_decoder;
use oxideav_core::{CodecId, CodecParameters, Decoder, Error, Frame, Packet, SampleFormat, TimeBase};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub struct Dolby {
    interno: Box<dyn Decoder>,
    canais: u32,
}

fn criar(canais: u32) -> Option<Box<dyn Decoder>> {
    let mut p = CodecParameters::audio(CodecId::new("ac3"));
    p.sample_format = Some(SampleFormat::F32);
    // Três ou quatro caixas não são um arranjo comum no Windows: junta em estéreo.
    p.channels = matches!(canais, 3 | 4).then_some(2);
    make_decoder(&p).ok()
}

impl Dolby {
    pub fn novo(trilha: &Trilha) -> Option<Self> {
        Some(Self {
            interno: criar(trilha.canais)?,
            canais: trilha.canais,
        })
    }

    pub fn limpar(&mut self) {
        _ = self.interno.reset();
    }

    /// Acrescenta a `som` o que sair deste pacote. Um quadro estragado é pulado.
    pub fn decodificar(&mut self, p: &Pacote, som: &mut Som) {
        // O decodificador é de terceiros e lê dados da rede: uma falha nele não derruba o vídeo.
        let r = catch_unwind(AssertUnwindSafe(|| self.passar(p, som)));
        if r.is_err()
            && let Some(d) = criar(self.canais)
        {
            som.dados.clear();
            self.interno = d;
        }
    }

    fn passar(&mut self, p: &Pacote, som: &mut Som) {
        let pacote = Packet::new(0, TimeBase::new(1, SEGUNDO), p.dados.clone()).with_pts(p.pts);
        if self.interno.send_packet(&pacote).is_err() {
            self.limpar();
            return;
        }
        // Cada quadro consome dados do pacote; o limite só evita um laço sem fim.
        for _ in 0..64 {
            match self.interno.receive_frame() {
                Ok(Frame::Audio(a)) => {
                    let Some(b) = a.data.first().filter(|_| a.samples > 0) else {
                        continue;
                    };
                    let canais = (b.len() / 4 / a.samples as usize) as u32;
                    if canais == 0 {
                        continue;
                    }
                    if som.dados.is_empty() {
                        som.canais = canais;
                        som.taxa = p.trilha.taxa;
                        if let Some(t) = a.pts.filter(|t| (t - p.pts).abs() < SEGUNDO) {
                            som.pts = t;
                        }
                    } else if som.canais != canais {
                        // Mudou de estéreo para 5.1 no meio do pacote: fica o começo.
                        continue;
                    }
                    som.dados.extend(b.chunks_exact(4).map(|x| {
                        let v = f32::from_le_bytes([x[0], x[1], x[2], x[3]]);
                        if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
                    }));
                }
                Ok(_) => {}
                Err(Error::NeedMore | Error::Eof) => break,
                Err(_) => {
                    self.limpar();
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::player::{Codec, Demux, es::Es};
    use std::sync::Arc;

    /// Tom de 1 kHz com pico de 0,25, em 5.1 (AC-3) e em estéreo (E-AC-3).
    const AMOSTRAS: [(&[u8], u32); 2] = [
        (include_bytes!("../../tests/dados/tom.ac3"), 6),
        (include_bytes!("../../tests/dados/tom.eac3"), 2),
    ];

    fn pacotes(b: &[u8]) -> Vec<Pacote> {
        let mut es = Es::novo(Box::new(std::io::Cursor::new(b.to_vec())), Codec::Ac3, false);
        std::iter::from_fn(|| es.proximo().unwrap()).collect()
    }

    #[test]
    fn toca_o_tom_no_volume_certo() {
        for (b, canais) in AMOSTRAS {
            let v = pacotes(b);
            let mut d = Dolby::novo(&v[0].trilha).unwrap();
            let mut esquerda: Vec<f32> = Vec::new();
            for p in &v {
                let mut som = Som {
                    pts: p.pts,
                    ..Som::default()
                };
                d.decodificar(p, &mut som);
                assert_eq!((som.canais, som.taxa, som.pts), (canais, 48_000, p.pts));
                assert_eq!(som.dados.len(), 1536 * canais as usize);
                esquerda.extend(som.dados.iter().step_by(canais as usize));
            }
            // O começo é a entrada gradual do codificador.
            let meio = &esquerda[3072..esquerda.len() - 1536];
            let pico = meio.iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!((0.23..0.27).contains(&pico), "pico {pico}");
            let voltas = meio.windows(2).filter(|j| j[0] < 0.0 && j[1] >= 0.0).count();
            let hz = voltas as f32 * 48_000.0 / meio.len() as f32;
            assert!((980.0..1020.0).contains(&hz), "{hz} Hz");
        }
    }

    #[test]
    fn dados_estragados_nao_derrubam() {
        let mut semente = 7u32;
        let mut sorte = || {
            semente = semente.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (semente >> 8) as usize
        };
        for (b, _) in AMOSTRAS {
            let bons = pacotes(b);
            let mut d = Dolby::novo(&bons[0].trilha).unwrap();
            let mut som = Som::default();
            for i in 0..400 {
                let bom = &bons[i % bons.len()];
                let mut dados = bom.dados.clone();
                for _ in 0..1 + sorte() % 6 {
                    let onde = sorte() % dados.len();
                    dados[onde] = sorte() as u8;
                }
                dados.truncate(dados.len() - sorte() % 3 * 40);
                let p = Pacote {
                    trilha: Arc::clone(&bom.trilha),
                    dados,
                    ..*bom
                };
                som.dados.clear();
                d.decodificar(&p, &mut som);
                assert!(som.dados.iter().all(|v| v.abs() <= 1.0));
            }
            // Com dados bons, o som volta.
            for p in &bons {
                som.dados.clear();
                d.decodificar(p, &mut som);
            }
            assert!(som.dados.iter().any(|v| v.abs() > 0.2));
        }
    }
}
