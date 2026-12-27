# Cópia corrigida do matroska-demuxer 0.7.0

Origem: https://crates.io/crates/matroska-demuxer/0.7.0 (Zlib, MIT ou Apache-2.0, à escolha). Sem os
testes de integração, que levam vídeos junto. O que muda:

- `src/ebml.rs`, `src/lib.rs`: o tamanho de um campo ou quadro tem limite. Antes, um arquivo
  estragado pedia mais memória do que existe, e o Windows encerrava o programa.
- `src/block.rs`, `src/ebml.rs`, `src/lib.rs`: contas com tamanhos e posições do arquivo não estouram.
- `src/lib.rs`: um sumário que aponta para si mesmo não prende mais a abertura.
- `src/lib.rs`: só o fim do arquivo conta como fim do vídeo. Antes, uma queda da rede também contava.
- `src/lib.rs`: `cue_times` mostra os tempos do índice.

Quando a versão publicada tiver tudo isto, troque esta pasta por ela no `Cargo.toml`.
