//! Desenha os quadros com o processador de vídeo da GPU em uma swapchain para o WinUI.
//!
//! Os blocos `unsafe` são chamadas a objetos COM do Windows, que o próprio Rust segura enquanto são
//! usados: os ponteiros passados apontam para variáveis locais, vivas até a chamada voltar. O que
//! foge disto está explicado no lugar.

use super::Tempo;
use crate::trancar;
use std::mem::ManuallyDrop;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, IMFSample, MFCreateDXGIDeviceManager};
use windows_core::{IUnknown, Interface, Result};

/// Como o decodificador descreve a imagem.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Formato {
    pub largura: u32,
    pub altura: u32,
    pub recorte: RECT,
    pub proporcao: (u32, u32),
    pub dxgi: DXGI_FORMAT,
    pub cor: DXGI_COLOR_SPACE_TYPE,
}

pub struct Quadro {
    pub pts: Tempo,
    pub textura: ID3D11Texture2D,
    pub indice: u32,
    pub formato: Formato,
    pub campos: D3D11_VIDEO_FRAME_FORMAT,
    /// Segura a textura: sem isto o decodificador a reaproveita antes da hora.
    pub _amostra: Option<IMFSample>,
}

pub struct Grafico {
    pub dispositivo: ID3D11Device,
    pub contexto: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    contexto_video: ID3D11VideoContext1,
    pub gerente: IMFDXGIDeviceManager,
}

impl Grafico {
    fn novo() -> Result<Self> {
        let (mut dispositivo, mut contexto) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dispositivo),
                None,
                Some(&mut contexto),
            )?;
            let (dispositivo, contexto) = (dispositivo.unwrap(), contexto.unwrap());
            _ = contexto.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut senha, mut gerente) = (0, None);
            MFCreateDXGIDeviceManager(&mut senha, &mut gerente)?;
            let gerente: IMFDXGIDeviceManager = gerente.unwrap();
            gerente.ResetDevice(&dispositivo, senha)?;
            Ok(Self {
                video: dispositivo.cast()?,
                contexto_video: contexto.cast()?,
                dispositivo,
                contexto,
                gerente,
            })
        }
    }
}

struct Processador {
    enumerador: ID3D11VideoProcessorEnumerator,
    processador: ID3D11VideoProcessor,
    entrada: Entrada,
}

/// Formato, entrelaçamento e se a imagem preenche a tela.
type Entrada = (Formato, D3D11_VIDEO_FRAME_FORMAT, bool);

struct Superficie {
    corrente: IDXGISwapChain2,
    tamanho: (u32, u32),
    processador: Option<Processador>,
    saida: Option<ID3D11VideoProcessorOutputView>,
}

pub struct Tela {
    pub(crate) grafico: Grafico,
    superficie: Mutex<Superficie>,
    /// Tamanho pedido pela janela, em pixels, e escala do monitor.
    pedido: Mutex<((u32, u32), (f32, f32))>,
    preencher: AtomicBool,
    versao: AtomicU32,
}

// SAFETY: o dispositivo está em modo multithread e a swapchain só é usada com o Mutex fechado.
unsafe impl Send for Tela {}
unsafe impl Sync for Tela {}

const BUFFERS: u32 = 2;

impl Tela {
    pub fn nova() -> Result<Self> {
        super::decod::iniciar_mf();
        let grafico = Grafico::novo()?;
        let corrente = unsafe {
            let dxgi: IDXGIDevice1 = grafico.dispositivo.cast()?;
            dxgi.SetMaximumFrameLatency(1)?;
            let fabrica: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            fabrica.CreateSwapChainForComposition(
                &grafico.dispositivo,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: 16,
                    Height: 16,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: BUFFERS,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..Default::default()
                },
                None,
            )?
        };
        Ok(Self {
            grafico,
            superficie: Mutex::new(Superficie {
                corrente: corrente.cast()?,
                tamanho: (16, 16),
                processador: None,
                saida: None,
            }),
            pedido: Mutex::new(((16, 16), (1.0, 1.0))),
            preencher: AtomicBool::new(false),
            versao: AtomicU32::new(0),
        })
    }

    /// Para entregar ao `SwapChainPanel`.
    pub fn corrente(&self) -> IUnknown {
        trancar(&self.superficie).corrente.cast().unwrap()
    }

    pub fn redimensionar(&self, pixels: (u32, u32), escala: (f32, f32)) {
        let novo = ((pixels.0.max(16), pixels.1.max(16)), escala);
        let mut p = trancar(&self.pedido);
        if *p != novo {
            *p = novo;
            self.versao.fetch_add(1, Relaxed);
        }
    }

    /// Corta as sobras para ocupar a tela toda, em vez de deixar faixas pretas.
    pub fn preencher(&self, sim: bool) {
        if self.preencher.swap(sim, Relaxed) != sim {
            self.versao.fetch_add(1, Relaxed);
        }
    }

    /// Muda a cada novo tamanho, para redesenhar o quadro parado.
    pub(crate) fn versao(&self) -> u32 {
        self.versao.load(Relaxed)
    }

    pub fn apagar(&self) {
        let s = trancar(&self.superficie);
        unsafe {
            let Ok(fundo) = s.corrente.GetBuffer::<ID3D11Texture2D>(0) else {
                return;
            };
            let mut alvo = None;
            _ = self
                .grafico
                .dispositivo
                .CreateRenderTargetView(&fundo, None, Some(&mut alvo));
            if let Some(alvo) = alvo {
                self.grafico
                    .contexto
                    .ClearRenderTargetView(&alvo, &[0.0, 0.0, 0.0, 1.0]);
                _ = s.corrente.Present(0, DXGI_PRESENT(0));
            }
        }
    }

    /// `ainda` é conferido com a tela reservada: um canal já fechado não desenha por cima do novo.
    pub(crate) fn mostrar(&self, q: &Quadro, ainda: impl Fn() -> bool) -> Result<()> {
        let mut s = trancar(&self.superficie);
        if !ainda() {
            return Ok(());
        }
        let g = &self.grafico;
        let (tamanho, escala) = *trancar(&self.pedido);
        unsafe {
            if s.tamanho != tamanho {
                s.saida = None;
                s.processador = None;
                g.contexto.ClearState();
                g.contexto.Flush();
                s.corrente.ResizeBuffers(
                    BUFFERS,
                    tamanho.0,
                    tamanho.1,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
                // O painel mede em pixels lógicos; a imagem já vem em pixels reais.
                s.corrente.SetMatrixTransform(&DXGI_MATRIX_3X2_F {
                    _11: 1.0 / escala.0,
                    _22: 1.0 / escala.1,
                    ..Default::default()
                })?;
                s.tamanho = tamanho;
            }
            let entrada = (q.formato, q.campos, self.preencher.load(Relaxed));
            if s.processador.as_ref().is_none_or(|p| p.entrada != entrada) {
                s.saida = None;
                s.processador = Some(self.processador(entrada, tamanho)?);
            }
            let p = s.processador.as_ref().unwrap();
            let saida = match &s.saida {
                Some(v) => v.clone(),
                None => {
                    let fundo: ID3D11Texture2D = s.corrente.GetBuffer(0)?;
                    let mut v = None;
                    g.video.CreateVideoProcessorOutputView(
                        &fundo,
                        &p.enumerador,
                        &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                            ..Default::default()
                        },
                        Some(&mut v),
                    )?;
                    v.unwrap()
                }
            };
            let mut vista = None;
            g.video.CreateVideoProcessorInputView(
                &q.textura,
                &p.enumerador,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: q.indice,
                        },
                    },
                },
                Some(&mut vista),
            )?;
            let mut fluxo = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(vista),
                ..Default::default()
            };
            let r = g
                .contexto_video
                .VideoProcessorBlt(&p.processador, &saida, 0, std::slice::from_ref(&fluxo));
            ManuallyDrop::drop(&mut fluxo.pInputSurface);
            r?;
            s.saida = Some(saida);
            s.corrente.Present(1, DXGI_PRESENT(0)).ok()
        }
    }

    unsafe fn processador(&self, entrada: Entrada, tamanho: (u32, u32)) -> Result<Processador> {
        let g = &self.grafico;
        let (f, campos, preencher) = entrada;
        let (origem, destino) = encaixar(&f, tamanho, preencher);
        let ritmo = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        unsafe {
            let enumerador = g
                .video
                .CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: campos,
                    InputFrameRate: ritmo,
                    InputWidth: f.largura,
                    InputHeight: f.altura,
                    OutputFrameRate: ritmo,
                    OutputWidth: tamanho.0,
                    OutputHeight: tamanho.1,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                })?;
            let p = g.video.CreateVideoProcessor(&enumerador, 0)?;
            let c = &g.contexto_video;
            // Sem os "realces" do driver, que gastam GPU e mudam a imagem.
            c.VideoProcessorSetStreamAutoProcessingMode(&p, 0, false);
            c.VideoProcessorSetStreamFrameFormat(&p, 0, campos);
            c.VideoProcessorSetStreamColorSpace1(&p, 0, f.cor);
            c.VideoProcessorSetOutputColorSpace1(&p, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            c.VideoProcessorSetOutputBackgroundColor(
                &p,
                false,
                &D3D11_VIDEO_COLOR {
                    Anonymous: D3D11_VIDEO_COLOR_0 {
                        RGBA: D3D11_VIDEO_COLOR_RGBA {
                            R: 0.0,
                            G: 0.0,
                            B: 0.0,
                            A: 1.0,
                        },
                    },
                },
            );
            c.VideoProcessorSetStreamSourceRect(&p, 0, true, Some(&origem));
            c.VideoProcessorSetStreamDestRect(&p, 0, true, Some(&destino));
            Ok(Processador {
                enumerador,
                processador: p,
                entrada,
            })
        }
    }

    /// Copia a imagem atual em BGRA; serve para conferir o player sem janela.
    pub fn foto(&self) -> Result<(u32, u32, Vec<u8>)> {
        let s = trancar(&self.superficie);
        let g = &self.grafico;
        unsafe {
            // Depois do Present, a imagem mostrada é o buffer 1.
            let origem: ID3D11Texture2D = s.corrente.GetBuffer(1)?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            origem.GetDesc(&mut d);
            d.Usage = D3D11_USAGE_STAGING;
            d.BindFlags = 0;
            d.MiscFlags = 0;
            d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copia = None;
            g.dispositivo.CreateTexture2D(&d, None, Some(&mut copia))?;
            let copia = copia.unwrap();
            g.contexto.CopyResource(&copia, &origem);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            g.contexto.Map(&copia, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let mut v = Vec::with_capacity((d.Width * d.Height * 4) as usize);
            for y in 0..d.Height as usize {
                // SAFETY: a textura mapeada tem `Height` linhas de `RowPitch` bytes, até o `Unmap`.
                let linha = (m.pData as *const u8).add(y * m.RowPitch as usize);
                v.extend(std::slice::from_raw_parts(linha, d.Width as usize * 4));
            }
            g.contexto.Unmap(&copia, 0);
            Ok((d.Width, d.Height, v))
        }
    }
}

/// Parte da imagem e lugar dela na tela, sem mudar a proporção: inteira e centralizada, ou
/// cortada para ocupar tudo.
fn encaixar(f: &Formato, (l, a): (u32, u32), preencher: bool) -> (RECT, RECT) {
    let largura = f64::from(f.recorte.right - f.recorte.left) * f64::from(f.proporcao.0) / f64::from(f.proporcao.1);
    let altura = f64::from(f.recorte.bottom - f.recorte.top);
    if preencher {
        let e = (f64::from(l) / largura).max(f64::from(a) / altura);
        // Sobra de cada lado, em pontos da imagem; par, por causa das cores a cada dois pontos.
        let sobra = |total: i32, usado: f64| ((f64::from(total) * (1.0 - usado) / 2.0) as i32) & !1;
        let x = sobra(f.recorte.right - f.recorte.left, f64::from(l) / (largura * e));
        let y = sobra(f.recorte.bottom - f.recorte.top, f64::from(a) / (altura * e));
        let origem = RECT {
            left: f.recorte.left + x,
            top: f.recorte.top + y,
            right: f.recorte.right - x,
            bottom: f.recorte.bottom - y,
        };
        let destino = RECT {
            left: 0,
            top: 0,
            right: l as i32,
            bottom: a as i32,
        };
        return (origem, destino);
    }
    let e = (f64::from(l) / largura).min(f64::from(a) / altura);
    let (w, h) = ((largura * e).round() as i32, (altura * e).round() as i32);
    let (x, y) = ((l as i32 - w) / 2, (a as i32 - h) / 2);
    let destino = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    (f.recorte, destino)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn imagem_encaixada() {
        let mut f = Formato {
            largura: 1920,
            altura: 1088,
            recorte: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            proporcao: (1, 1),
            dxgi: DXGI_FORMAT_NV12,
            cor: DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
        };
        let r = encaixar(&f, (1000, 1000), false).1;
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 218, 1000, 781));
        let (o, d) = encaixar(&f, (1000, 1000), true);
        assert_eq!((o.left, o.top, o.right, o.bottom), (420, 0, 1500, 1080));
        assert_eq!((d.right, d.bottom), (1000, 1000));
        // 720x576 com pixel 16:15 vira 4:3.
        f.recorte.right = 720;
        f.recorte.bottom = 576;
        f.proporcao = (16, 15);
        let r = encaixar(&f, (1920, 1080), false).1;
        assert_eq!((r.left, r.right), (240, 1680));
    }
}
