//! Vídeos em servidores FTP e FTPS.

use crate::rede::{Aberta, Faixa, em_palavras, falha, recusa};
use crate::torrent::decodificar;
use std::io::{self, Read};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;
use suppaftp::native_tls::TlsConnector;
use suppaftp::types::{FileType, Mode};
use suppaftp::{FtpError, ImplFtpStream, NativeTlsConnector, NativeTlsFtpStream, TlsStream};

const PRAZO: Duration = Duration::from_secs(20);

pub fn eh_ftp(url: &str) -> bool {
    url.starts_with("ftp://") || url.starts_with("ftps://")
}

/// `esquema://usuário:senha@servidor:porta/resto`, já decodificado.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Endereco {
    pub usuario: String,
    pub senha: String,
    pub servidor: String,
    pub porta: Option<u16>,
    /// Sem a primeira barra.
    pub resto: String,
}

pub(crate) fn separar(url: &str) -> Option<Endereco> {
    let r = url.split_once("://")?.1;
    let (local, resto) = r.split_once('/').unwrap_or((r, ""));
    let (conta, local) = local.rsplit_once('@').unwrap_or(("", local));
    let (usuario, senha) = conta.split_once(':').unwrap_or((conta, ""));
    let (servidor, porta) = match local.rsplit_once(':') {
        Some((s, p)) if !p.ends_with(']') => (s, Some(p.parse().ok()?)),
        _ => (local, None),
    };
    let servidor = servidor.trim_start_matches('[').trim_end_matches(']');
    (!servidor.is_empty()).then(|| Endereco {
        usuario: decodificar(usuario),
        senha: decodificar(senha),
        servidor: servidor.into(),
        porta,
        resto: decodificar(resto),
    })
}

/// Mensagem sem o endereço, que pode levar usuário e senha.
fn erro(e: FtpError) -> io::Error {
    match e {
        FtpError::ConnectionError(e) => falha(em_palavras(&e)),
        FtpError::UnexpectedResponse(r) if (500..600).contains(&r.status.code()) => {
            recusa(&format!("o servidor FTP recusou o pedido ({})", r.status.code()))
        }
        FtpError::UnexpectedResponse(r) => falha(format!("o servidor FTP respondeu {}", r.status.code())),
        _ => falha("a conexão com o servidor FTP não deu certo"),
    }
}

fn conectar(e: &Endereco, porta: u16) -> io::Result<TcpStream> {
    let mut motivo = falha("o servidor FTP não foi encontrado");
    for a in (e.servidor.as_str(), porta)
        .to_socket_addrs()
        .map_err(|e| falha(em_palavras(&e)))?
    {
        match TcpStream::connect_timeout(&a, PRAZO) {
            Ok(c) => {
                c.set_read_timeout(Some(PRAZO))?;
                c.set_write_timeout(Some(PRAZO))?;
                return Ok(c);
            }
            Err(e) => motivo = falha(em_palavras(&e)),
        }
    }
    Err(motivo)
}

pub(crate) fn abrir(url: &str, faixa: Faixa) -> io::Result<Aberta> {
    let e = separar(url)
        .filter(|e| {
            !e.resto.contains(['\r', '\n']) && !e.usuario.contains(['\r', '\n']) && !e.senha.contains(['\r', '\n'])
        })
        .ok_or_else(|| recusa("o endereço FTP está errado"))?;
    if !url.starts_with("ftps://") {
        let c = suppaftp::FtpStream::connect_with_stream(conectar(&e, e.porta.unwrap_or(21))?).map_err(erro)?;
        return ler(c, url, &e, faixa);
    }
    let tls = || TlsConnector::new().map(NativeTlsConnector::from).map_err(falha);
    let porta = e.porta.unwrap_or(990);
    let c = conectar(&e, porta)?;
    let c = if porta == 990 {
        NativeTlsFtpStream::connect_secure_implicit_with_stream(c, tls()?, &e.servidor)
    } else {
        NativeTlsFtpStream::connect_with_stream(c)
            .and_then(|c| Ok((c, tls().map_err(FtpError::ConnectionError)?)))
            .and_then(|(c, t)| c.into_secure(t, &e.servidor))
    };
    ler(c.map_err(erro)?, url, &e, faixa)
}

fn ler<T: TlsStream + Send + 'static>(
    mut c: ImplFtpStream<T>,
    url: &str,
    e: &Endereco,
    faixa: Faixa,
) -> io::Result<Aberta> {
    let anonimo = e.usuario.is_empty();
    let (usuario, senha) = if anonimo {
        ("anonymous", "anonymous@")
    } else {
        (e.usuario.as_str(), e.senha.as_str())
    };
    // Os dados vêm do mesmo servidor, diga ele o endereço que disser.
    c.set_passive_nat_workaround(true);
    if e.servidor.contains(':') {
        c.set_mode(Mode::ExtendedPassive);
    }
    c.login(usuario, senha).map_err(erro)?;
    c.transfer_type(FileType::Binary).map_err(erro)?;
    let tamanho = c.size(&e.resto).map_err(erro)? as u64;
    let (de, ate) = faixa.unwrap_or_default();
    let ate = ate.map_or(tamanho, |a| (a + 1).min(tamanho));
    if de > 0 {
        c.resume_transfer(usize::try_from(de).map_err(falha)?).map_err(erro)?;
    }
    let dados = c.retr_as_stream(&e.resto).map_err(erro)?;
    dados.get_ref().get_ref().set_read_timeout(Some(PRAZO))?;
    let corpo = Corpo { dados, _comandos: c };
    Ok(Aberta {
        url: url.into(),
        tamanho: Some(tamanho),
        parcial: true,
        corpo: Box::new(corpo.take(ate.saturating_sub(de))),
    })
}

/// Os dados, com a conexão de comandos aberta enquanto eles vêm.
struct Corpo<D, C> {
    dados: D,
    _comandos: C,
}

impl<D: Read, C> Read for Corpo<D, C> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.dados.read(b)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    /// Servidor FTP mínimo, com um arquivo só.
    fn servidor(caminho: &'static str, dados: Vec<u8>) -> u16 {
        let s = TcpListener::bind("127.0.0.1:0").unwrap();
        let porta = s.local_addr().unwrap().port();
        thread::spawn(move || {
            for c in s.incoming().flatten() {
                let dados = dados.clone();
                thread::spawn(move || {
                    let mut w = c.try_clone().unwrap();
                    let mut diz = |t: &str| w.write_all(format!("{t}\r\n").as_bytes()).is_ok();
                    let (mut de, mut espera) = (0, None);
                    diz("220 oi");
                    for l in BufReader::new(c).lines().map_while(Result::ok) {
                        let (comando, resto) = l.split_once(' ').unwrap_or((&l, ""));
                        let bom = match comando {
                            "USER" => diz("331 senha"),
                            "PASS" if resto == "s@nha" => diz("230 entrou"),
                            "PASS" => diz("530 senha errada"),
                            "TYPE" => diz("200 ok"),
                            "SIZE" if resto == caminho => diz(&format!("213 {}", dados.len())),
                            "SIZE" => diz("550 não tem"),
                            "REST" => {
                                de = resto.parse().unwrap();
                                diz("350 ok")
                            }
                            "PASV" => {
                                let d = TcpListener::bind("127.0.0.1:0").unwrap();
                                let p = d.local_addr().unwrap().port();
                                espera = Some(d);
                                diz(&format!("227 Entering Passive Mode (127,0,0,1,{},{})", p >> 8, p & 255))
                            }
                            "RETR" => {
                                diz("150 vai");
                                let (mut d, _) = espera.take().unwrap().accept().unwrap();
                                _ = d.write_all(&dados[de..]);
                                de = 0;
                                drop(d);
                                diz("226 foi")
                            }
                            _ => diz("502 não sei"),
                        };
                        if !bom {
                            break;
                        }
                    }
                });
            }
        });
        porta
    }

    #[test]
    fn separa_o_endereco() {
        let e = separar("ftp://eu:s%40nha@h.com:2121/a%20b/c.mkv").unwrap();
        assert_eq!(
            (
                e.usuario.as_str(),
                e.senha.as_str(),
                e.servidor.as_str(),
                e.porta,
                e.resto.as_str()
            ),
            ("eu", "s@nha", "h.com", Some(2121), "a b/c.mkv")
        );
        assert_eq!(separar("ftp://h.com/c.mkv").unwrap().porta, None);
        assert_eq!(separar("ftp://"), None);
    }

    #[test]
    fn le_do_meio_do_arquivo() {
        let dados: Vec<u8> = (0..200_000u32).map(|i| ((i * 7) >> 3) as u8).collect();
        let porta = servidor("filmes/a b.mkv", dados.clone());
        let ler = |url: &str, faixa: Faixa| {
            let mut a = abrir(url, faixa)?;
            let mut v = Vec::new();
            a.corpo.read_to_end(&mut v)?;
            Ok::<_, io::Error>((a.tamanho, v))
        };
        let certo = format!("ftp://eu:s%40nha@127.0.0.1:{porta}/filmes/a%20b.mkv");
        assert_eq!(ler(&certo, None).unwrap(), (Some(200_000), dados.clone()));
        assert_eq!(
            ler(&certo, Some((150_000, Some(150_009)))).unwrap().1,
            dados[150_000..150_010]
        );
        assert_eq!(ler(&certo, Some((199_990, None))).unwrap().1, dados[199_990..]);
        for errado in [
            format!("ftp://eu:x@127.0.0.1:{porta}/filmes/a%20b.mkv"),
            format!("ftp://eu:s%40nha@127.0.0.1:{porta}/outro.mkv"),
        ] {
            let e = ler(&errado, None).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::NotFound);
            assert!(!e.to_string().contains("127.0.0.1"));
        }
    }
}
