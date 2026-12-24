# Cópia corrigida do oxideav-ac3 0.0.13

Origem: https://crates.io/crates/oxideav-ac3/0.0.13 (MIT, veja `LICENSE`). Sem os testes e exemplos.
Só mudam duas coisas, ambas em quadros que ligam e desligam uma ferramenta no meio:

- `src/audblk.rs`: sem acoplamento (`cplinu = 0`), os canais deixam de estar marcados como acoplados.
  Antes, `chbwcod` não era lido e o resto do quadro saía como ruído até 640 vezes acima do volume.
- `src/eac3/dsp.rs`: a divisão de bandas padrão da extensão espectral vale uma vez por quadro. Antes,
  religar a extensão descartava a divisão já recebida e o resto do quadro ficava mudo.

Quando a versão publicada tiver as duas, troque esta pasta por ela no `Cargo.toml`.
