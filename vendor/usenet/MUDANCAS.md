# Cópia alterada do usenet 0.3.0

Origem: https://crates.io/crates/usenet/0.3.0 (MIT, veja `LICENSE`). Sem os testes e exemplos.
Só mudam duas coisas, em `src/nntp/connection.rs`: servidor sem usuário não recebe pedido de senha, e a conexão segura usa a do próprio Windows (`native-tls`)
no lugar da `rustls`, que traz código em C e em montagem. O SharkTV só leva código em Rust.
