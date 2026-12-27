//! Descobre o formato pelo conteúdo, não pela extensão, e abre o leitor certo.

use super::hls::Hls;
use super::mkv::Mkv;
use super::mp4::Mp4;
use super::ts::Ts;
use super::{Continuo, Demux, Pacote, Trilha, es};
use crate::formato::Fonte;
use crate::rede::{self, Arquivo, falha};
use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

pub fn abrir(fonte: &Fonte, altura_maxima: u32) -> io::Result<Box<dyn Demux>> {
    let mut a = rede::abrir(fonte, None)?;
    let mut inicio = vec![0; 8192];
    let mut n = 0;
    while n < inicio.len() {
        match a.corpo.read(&mut inicio[n..])? {
            0 => break,
            lidos => n += lidos,
        }
    }
    inicio.truncate(n);
    let texto = inicio.trim_ascii_start();
    let texto = texto.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(texto);
    if texto.starts_with(b"#EXTM3U") {
        a.corpo.take(32 * 1024 * 1024).read_to_end(&mut inicio)?;
        return Ok(Box::new(Hls::abrir(
            fonte,
            &String::from_utf8_lossy(&inicio),
            &a.url,
            altura_maxima,
        )?));
    }
    let arquivo = || {
        let f = Fonte {
            url: a.url.clone(),
            ..fonte.clone()
        };
        a.tamanho
            .map(|t| Arquivo::novo(f, t))
            .ok_or_else(|| falha("o servidor não informa o tamanho do vídeo"))
    };
    if inicio.get(4..8).is_some_and(|t| {
        [b"ftyp", b"moov", b"free", b"mdat", b"skip", b"wide"]
            .iter()
            .any(|x| t == *x)
    }) {
        return Ok(Box::new(Mp4::abrir(arquivo()?)?));
    }
    if inicio.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Ok(Box::new(Mkv::abrir(arquivo()?)?));
    }
    let corpo: Box<dyn Read + Send> = Box::new(io::Cursor::new(inicio.clone()).chain(a.corpo));
    if (0..188.min(n)).any(|i| (0..4).all(|k| inicio.get(i + k * 188) == Some(&0x47))) {
        return Ok(Box::new(FonteTs {
            fonte: fonte.clone(),
            corpo,
            ts: Ts::default(),
            tempo: Continuo::default(),
            tamanho: a.tamanho,
            lidos: 0,
            quedas: 0,
            bloco: vec![0; 64 * 1024],
        }));
    }
    if let Some(c) = es::detectar(&inicio) {
        return Ok(Box::new(es::Es::novo(corpo, c, a.tamanho.is_none())));
    }
    let pagina = texto.first() == Some(&b'<') || texto.first() == Some(&b'{');
    Err(falha(match (n, pagina) {
        (0, _) => "o servidor não enviou nada",
        (_, true) => "o servidor devolveu uma página em vez do vídeo",
        _ => "formato de vídeo desconhecido",
    }))
}

/// TS contínuo, reaberto quando a conexão cai: um canal volta no ponto ao vivo; um arquivo, de onde parou.
struct FonteTs {
    fonte: Fonte,
    corpo: Box<dyn Read + Send>,
    ts: Ts,
    tempo: Continuo,
    /// Só os arquivos têm.
    tamanho: Option<u64>,
    lidos: u64,
    quedas: u32,
    bloco: Vec<u8>,
}

impl FonteTs {
    fn reabrir(&mut self) -> io::Result<()> {
        let de = self.tamanho.map(|_| (self.lidos, None));
        let a = rede::abrir(&self.fonte, de)?;
        self.corpo = a.corpo;
        if de.is_none() {
            self.ts.limpar();
            self.tempo.descontinuidade(true, true);
        } else if !a.parcial {
            // Servidor que manda tudo de novo: o que já veio é descartado.
            io::copy(&mut (&mut self.corpo).take(self.lidos), &mut io::sink())?;
        }
        Ok(())
    }
}

impl Demux for FonteTs {
    fn trilhas(&self) -> Vec<Arc<Trilha>> {
        self.ts.trilhas()
    }

    fn proximo(&mut self) -> io::Result<Option<Pacote>> {
        loop {
            if let Some(p) = self.ts.saida.pop_front() {
                return Ok(Some(p));
            }
            match self.corpo.read(&mut self.bloco) {
                Ok(n) if n > 0 => {
                    self.quedas = 0;
                    self.lidos += n as u64;
                    self.ts.receber(&self.bloco[..n], &mut self.tempo);
                }
                Ok(_) if self.tamanho.is_some_and(|t| self.lidos >= t) => {
                    self.ts.terminar(&mut self.tempo);
                    return Ok(self.ts.saida.pop_front());
                }
                caiu => {
                    self.quedas += 1;
                    if self.quedas > 8 {
                        return Err(caiu.err().unwrap_or_else(|| falha("o canal parou de transmitir")));
                    }
                    std::thread::sleep(Duration::from_millis(300 * u64::from(self.quedas.min(7))));
                    // Sem conseguir, a leitura falha de novo e conta como outra queda.
                    _ = self.reabrir();
                }
            }
        }
    }

    fn escolher_audio(&mut self, id: u32) {
        self.ts.escolher_audio(id);
    }
}
