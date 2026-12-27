#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(non_snake_case)] // o executável se chama SharkTV

mod aviso;
mod bandeja;
mod midia;
mod sistema;
mod ui;

fn main() -> windows_core::Result<()> {
    if !bandeja::unico() {
        return Ok(());
    }
    ui::abrir()
}
