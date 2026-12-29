//! Ícone perto do relógio: a janela se esconde em vez de fechar, e avisos e gravações continuam.
//! Também garante um só SharkTV por pasta de dados.

use crate::sistema::ICONE;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, SetWindowSubclass, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// O que o usuário pediu à janela ou ao ícone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pedido {
    /// O botão de fechar da janela.
    Fechar,
    Abrir,
    /// Encerrar de vez.
    Sair,
}

const VIGIA: usize = 3;
const DO_ICONE: u32 = WM_APP + 77;
/// Seleção pelo teclado, sem nome no Windows.
const PELO_TECLADO: u32 = NIN_SELECT | 1;
const ABRIR: usize = 1;
const SAIR: usize = 2;

#[derive(Clone, Copy)]
struct Recados {
    abrir: u32,
    sair: u32,
    /// O Explorador reiniciou e perdeu os ícones.
    barra: u32,
}

type Avisar = Rc<dyn Fn(Pedido)>;

thread_local! {
    static AVISAR: RefCell<Option<Avisar>> = const { RefCell::new(None) };
    static RECADOS: Cell<Recados> = const { Cell::new(Recados { abrir: 0, sair: 0, barra: 0 }) };
    /// O texto do ícone; `None` com ele fora da barra.
    static DICA: RefCell<Option<String>> = const { RefCell::new(None) };
    static SAINDO: Cell<bool> = const { Cell::new(false) };
}

static UNICO: AtomicIsize = AtomicIsize::new(0);

fn recados() -> Recados {
    // SAFETY: só registra nomes de mensagens; os mesmos nomes dão os mesmos números.
    unsafe {
        Recados {
            abrir: RegisterWindowMessageW(w!("SharkTV.Abrir")),
            sair: RegisterWindowMessageW(w!("SharkTV.Sair")),
            barra: RegisterWindowMessageW(w!("TaskbarCreated")),
        }
    }
}

/// Número da pasta de dados: cópias de teste não se misturam com a do usuário.
fn quem() -> usize {
    let pasta = nucleo::dados::pasta().to_string_lossy().to_lowercase();
    nucleo::dados::resumo(&pasta) as usize
}

/// `false` se já havia um SharkTV aberto, que é trazido para a frente.
pub fn unico() -> bool {
    let quem = quem();
    // SAFETY: o nome vive durante a chamada; a mensagem não leva ponteiros.
    unsafe {
        let Ok(h) = CreateMutexW(None, false, &HSTRING::from(format!("SharkTV-{quem:016x}"))) else {
            return true;
        };
        if GetLastError() != ERROR_ALREADY_EXISTS {
            UNICO.store(h.0 as isize, Relaxed);
            return true;
        }
        _ = CloseHandle(h);
        _ = AllowSetForegroundWindow(ASFW_ANY);
        _ = PostMessageW(Some(HWND_BROADCAST), recados().abrir, WPARAM(quem), LPARAM(0));
    }
    false
}

/// Passa a cuidar do fechamento da janela. Chame na thread dela.
pub fn ligar(janela: isize, avisar: impl Fn(Pedido) + 'static) {
    AVISAR.set(Some(Rc::new(avisar)));
    RECADOS.set(recados());
    // SAFETY: a janela é a do próprio app e a função vive durante todo o programa.
    unsafe { _ = SetWindowSubclass(HWND(janela as *mut c_void), Some(vigiar), VIGIA, 0) };
}

fn avisar(p: Pedido) {
    // A cópia deixa a célula livre: o aviso pode voltar a este módulo.
    let f = AVISAR.with_borrow(Clone::clone);
    if let Some(f) = f {
        f(p);
    }
}

fn icone(h: HWND, dica: &str) -> NOTIFYICONDATAW {
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: h,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: DO_ICONE,
        ..Default::default()
    };
    // SAFETY: o ícone é um recurso do executável; o número no lugar do nome é previsto por LoadImageW.
    unsafe {
        let modulo = GetModuleHandleW(None).unwrap_or_default();
        if let Ok(i) = LoadImageW(
            Some(modulo.into()),
            PCWSTR(ICONE as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        ) {
            d.hIcon = HICON(i.0);
        }
    }
    // O último lugar fica com o zero do fim.
    let cabe = d.szTip.len() - 1;
    for (a, b) in d.szTip[..cabe].iter_mut().zip(dica.encode_utf16()) {
        *a = b;
    }
    d
}

fn por_icone(h: HWND, dica: &str) -> bool {
    let mut d = icone(h, dica);
    // SAFETY: a estrutura vive durante as chamadas.
    unsafe {
        if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
            return false;
        }
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
    true
}

fn tirar_icone(h: HWND) {
    if DICA.take().is_some() {
        // SAFETY: a estrutura vive durante a chamada.
        unsafe { _ = Shell_NotifyIconW(NIM_DELETE, &icone(h, "")) };
    }
}

/// Esconde a janela e deixa o ícone. `false` se o Windows recusou o ícone: a janela fica, porque sem
/// ele não haveria como voltar.
pub fn esconder(janela: isize, dica: &str) -> bool {
    let h = HWND(janela as *mut c_void);
    if DICA.with_borrow(Option::is_none) && !por_icone(h, dica) {
        return false;
    }
    DICA.set(Some(dica.into()));
    // SAFETY: a janela é a do próprio app.
    unsafe { _ = ShowWindow(h, SW_HIDE) };
    true
}

/// Só o ícone à vista.
pub fn escondida() -> bool {
    DICA.with_borrow(Option::is_some)
}

/// Volta a mostrar a janela. Sem `na_frente`, só na barra de tarefas, sem atrapalhar quem usa outro programa.
pub fn mostrar(janela: isize, na_frente: bool) {
    let h = HWND(janela as *mut c_void);
    tirar_icone(h);
    // SAFETY: a janela é a do próprio app.
    unsafe {
        if !na_frente {
            _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
        } else if !IsWindowVisible(h).as_bool() {
            _ = ShowWindow(h, SW_SHOW);
        }
    }
    if na_frente {
        crate::sistema::trazer(janela);
    }
}

/// Muda o texto do ícone, se ele está na barra.
pub fn dica(janela: isize, texto: &str) {
    let muda = DICA.with_borrow(|d| d.as_deref().is_some_and(|d| d != texto));
    if muda {
        // SAFETY: a estrutura vive durante a chamada.
        unsafe { _ = Shell_NotifyIconW(NIM_MODIFY, &icone(HWND(janela as *mut c_void), texto)) };
        DICA.set(Some(texto.into()));
    }
}

/// Fecha a janela de verdade, o que encerra o app.
pub fn sair(janela: isize) {
    SAINDO.set(true);
    // Quem abrir o app agora já não encontra este.
    let h = UNICO.swap(0, Relaxed);
    // SAFETY: o identificador é o guardado em `unico`, fechado uma vez só; a janela é a do próprio app.
    unsafe {
        if h != 0 {
            _ = CloseHandle(HANDLE(h as *mut c_void));
        }
        _ = PostMessageW(Some(HWND(janela as *mut c_void)), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

fn menu(h: HWND, x: i32, y: i32) {
    // SAFETY: o menu é criado e destruído aqui, e os textos vivem durante as chamadas.
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let situacao = DICA.with_borrow(|d| d.clone().unwrap_or_default());
        if let Some((_, s)) = situacao.split_once(": ") {
            // O & sublinharia a letra seguinte.
            let s = HSTRING::from(s.replace('&', "&&"));
            _ = AppendMenuW(m, MF_STRING | MF_GRAYED, 0, &s);
            _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        }
        _ = AppendMenuW(m, MF_STRING, ABRIR, w!("Abrir o SharkTV"));
        _ = AppendMenuW(m, MF_STRING, SAIR, w!("Fechar de vez"));
        _ = SetMenuDefaultItem(m, ABRIR as u32, 0);
        // Sem isto, o menu não some ao clicar fora dele.
        _ = SetForegroundWindow(h);
        let escolha = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, x, y, None, h, None);
        _ = DestroyMenu(m);
        match escolha.0 as usize {
            ABRIR => avisar(Pedido::Abrir),
            SAIR => avisar(Pedido::Sair),
            _ => {}
        }
    }
}

unsafe extern "system" fn vigiar(h: HWND, m: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    let r = RECADOS.get();
    match m {
        WM_CLOSE if !SAINDO.get() => {
            avisar(Pedido::Fechar);
            return LRESULT(0);
        }
        // O Windows está desligando: nada de se esconder.
        WM_ENDSESSION if w.0 != 0 => SAINDO.set(true),
        DO_ICONE => {
            match l.0 as u32 & 0xffff {
                NIN_SELECT | PELO_TECLADO => avisar(Pedido::Abrir),
                WM_CONTEXTMENU => menu(h, i32::from(w.0 as i16), i32::from((w.0 >> 16) as i16)),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_DESTROY => tirar_icone(h),
        _ if m == r.abrir && r.abrir != 0 && w.0 == quem() => {
            avisar(Pedido::Abrir);
            return LRESULT(0);
        }
        _ if m == r.sair && r.sair != 0 => {
            avisar(Pedido::Sair);
            return LRESULT(0);
        }
        _ if m == r.barra && r.barra != 0 => {
            if let Some(d) = DICA.with_borrow(Clone::clone) {
                por_icone(h, &d);
            }
        }
        _ => {}
    }
    // SAFETY: chamada pelo Windows na thread da janela, com os argumentos da própria mensagem.
    unsafe { DefSubclassProc(h, m, w, l) }
}
