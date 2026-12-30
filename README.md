<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/sharktv-nome-escuro.svg">
    <img src="assets/sharktv-nome.svg" width="374" alt="SharkTV">
  </picture>
</h1>

Canais, filmes, séries e rádios das suas listas, em um app leve para Windows. Tudo em Rust, com
WinUI 3 e player próprio.

**O SharkTV não traz, não indica e não hospeda nenhuma lista.** Você adiciona as suas, e é
responsável por ter direito ao que elas oferecem.

**[Baixar a versão mais recente](https://github.com/SharkSource/SharkTV/releases/latest)**

## Instalar

- **`sharktv-…-instalador.exe`** (recomendado): instala só para o seu usuário, sem administrador. Para
  remover, use *Aplicativos instalados*, nas Configurações do Windows.
- **`sharktv-…-x64.zip`**: sem instalação. Extraia tudo em uma pasta e abra o `SharkTV.exe`.

Requer o Windows 10 1809 ou mais novo, de 64 bits. O programa não tem assinatura digital, então o
Windows pode exibir um aviso na primeira vez. As somas SHA-256 acompanham cada versão.

## Listas aceitas

| Tipo | O que informar |
| --- | --- |
| Saimo TV | Os mesmos endereços de canais e de filmes e séries usados no Saimo TV |
| M3U ou Xtream | O link `.m3u`, ou o `get.php` com usuário e senha, dado pelo seu provedor |
| Arquivo | Um `.m3u` do computador, relido a cada abertura |

Fontes com proteção (DRM) ou que só tocam em um player da web não são abertas.

## O que faz

- **Ao vivo**: canais por categoria e guia de programação em grade. Dá para pausar e voltar até uma hora
  do que já passou.
- **Gravação** de canais, na hora ou marcada pelo guia, em arquivos `.mkv` na pasta *Vídeos\SharkTV*.
- **Gravar a série**: marque uma vez no guia e todos os episódios seguintes são gravados, sem repetir as
  reprises. Quando o guia não descreve cada episódio, vale uma exibição por dia.
- **Lembretes**: o Windows avisa quando um programa do guia ou um jogo marcado vai começar. Com as
  notificações do Windows desligadas, o aviso aparece no próprio app. Avisos e gravações marcadas
  dependem do SharkTV aberto ou perto do relógio, com o computador ligado.
- **Filmes e séries**: animes, doramas, novelas e infantil em abas próprias; filtros de gênero, ano e
  nota; ordem por popularidade, nome, ano ou nota; nota do IMDb, classificação e país na página de cada título.
- **Eventos**: jogos do dia por horário, com placar e o canal da sua lista que passa cada um.
- **Para você**: títulos das suas listas parecidos com o que você assistiu.
- **Continuar assistindo**, favoritos e episódios vistos. Versões repetidas do mesmo título aparecem uma
  vez só, com as fontes somadas.
- **Player**: vídeo em qualquer resolução que a placa de vídeo decodifique, até 8K, legendas com tamanho e
  cor, velocidade de 0,5x a 2x, troca de áudio e de fonte, preencher a tela e teclas de mídia do Windows. A fonte que funcionou é
  lembrada, e as que falham são puladas.
- **Séries**: botão para pular a abertura (ou pulo automático, em *Ajustes*) e contagem para o próximo episódio.
- **Perto do relógio**: fechar a janela não encerra o app, que continua avisando e gravando. Clique no ícone
  para voltar, ou com o botão direito para encerrar. Dá para mudar em *Ajustes*.
- **Janelinha** por cima das outras janelas e **timer para dormir**.
- **Legendas de fora**: arquivo `.srt`, `.vtt` ou `.zip` do computador, com ajuste de sincronia.
- **Som Dolby** (AC-3, E-AC-3 e TrueHD) **e DTS** em estéreo, 5.1 ou 7.1, sem depender de codec instalado no
  Windows. O DTS-HD toca pelo DTS comum que vem junto, e o Atmos, como 5.1 ou 7.1.
- **Saída de som** à escolha em *Ajustes*, sem mudar a do Windows.
- **Atualização**: baixa a versão nova sozinho e instala quando o app está fechado, ou escondido perto do
  relógio sem nada gravando e com o PC parado. No zip, avisa e abre a página de download.
- **Cópia dos dados** em arquivo, para levar a outro computador.

| Tecla | Efeito |
| --- | --- |
| `Espaço` ou `K` | Pausa e continua |
| `←` `→` | Volta ou avança 10 segundos |
| `↑` `↓` | Volume |
| `F`, `F11` ou dois cliques | Tela cheia |
| `Page Up` `Page Down` | Canal ou episódio seguinte e anterior |
| `Backspace` | Volta ao último canal |
| `S` | Pula a abertura, o resumo ou os créditos |
| `A` | Marca o começo e, na segunda vez, o fim da abertura |
| `I` | Janelinha |
| `G` `H` | Mostra a legenda 0,5 s antes ou depois |
| `M` | Sem som |
| `Esc` | Sai da tela cheia ou da janelinha, ou fecha o vídeo |

## Sinopses, elenco e parecidos

As notas do IMDb funcionam sem nenhuma chave. Sinopse, duração, direção, elenco, coleção e os nomes e
resumos dos episódios vêm do TMDB
e precisam de uma chave sua, gratuita: crie-a em
[themoviedb.org](https://www.themoviedb.org/settings/api) e cole em *Ajustes*.
Título que a lista traz sem o número do TMDB é procurado lá pelo nome e pelo ano.

Com a chave, os filtros de Filmes e Séries (gênero, ano, nota e categorias como Animes e Novelas) também vêm
do TMDB, e aparecem até nas listas que não trazem nada disso. Na primeira vez, uma lista com 40 mil
títulos leva uns 20 minutos para ser consultada, em segundo plano e com pausa enquanto um vídeo toca; os
filtros vão se completando nesse tempo. O resultado fica guardado por dois meses.
O que o TMDB não conhece continua com os dados da lista.

Na página de cada título aparecem os outros da mesma coleção, o elenco e os parecidos, sempre só com o que
existe nas suas listas. Clicar em alguém do elenco mostra os outros títulos com essa pessoa. Sem a chave,
os parecidos são escolhidos pelos gêneros e pela nota.

## Aberturas

Os pontos de abertura vêm do [TheIntroDB](https://theintrodb.org) e do [IntroDB](https://introdb.app), bases
abertas preenchidas por quem assiste. Só aparecem nos episódios que alguém já marcou, e podem ficar fora do
lugar se o seu vídeo tiver outro corte. Nesse caso, ou quando ninguém marcou, use a tecla `A` ou o botão da
bandeira no começo e no fim da abertura: a marca fica só no seu computador e vale para a temporada.

## Privacidade

Listas, favoritos, histórico e a chave do TMDB ficam só no seu computador, em `%APPDATA%\SharkTV`,
cifrados para o seu usuário do Windows. Capas e logos também ficam lá, sem cifra e com até 200 MB,
para abrir mais rápido. Para voltar o canal ao vivo, o que já passou fica em um arquivo temporário, apagado
quando o canal fecha; isso pode ser desligado em *Ajustes*. As gravações são arquivos comuns, sem cifra.

O app fala apenas com os servidores das suas listas e, para
notas, sinopses, elenco e placares, com IMDb, Wikidata, TMDB e ESPN. Ao tocar um episódio, consulta o
TheIntroDB e o IntroDB pelo número da série. Com a chave do TMDB,
envia a ele o número ou o nome dos filmes e séries das suas listas, para os filtros. Para se atualizar,
consulta o GitHub uma vez por dia e baixa o instalador, o que pode ser desligado em *Ajustes*. O arquivo exportado **não** é cifrado e
pode conter o usuário e a senha das suas listas.

## Compilar

Com o [Rust](https://rustup.rs) e as ferramentas de C++ do Visual Studio:

```powershell
cargo run --release --bin SharkTV   # exige o Windows App Runtime instalado
cargo test
./ferramentas/empacotar.ps1         # zip e instalador em target\pacotes
```

Uma tag `vX.Y.Z` igual à versão do `Cargo.toml` gera e publica a versão.

## Créditos e licença

- Notas: informações cedidas pelo [IMDb](https://www.imdb.com), usadas com permissão.
- Sinopses, elenco e coleções: este produto usa a API do TMDB, mas não é endossado nem certificado pelo TMDB.
- Aberturas: [TheIntroDB](https://theintrodb.org) e [IntroDB](https://introdb.app).
- Placares: ESPN.
- Som Dolby: [oxideav-ac3](https://crates.io/crates/oxideav-ac3), sob a licença MIT, com duas
  [correções](vendor/oxideav-ac3/MUDANCAS.md). Dolby é marca da Dolby Laboratories, sem vínculo com o SharkTV.
- Som DTS: [oxideav-dts](https://crates.io/crates/oxideav-dts), sob a licença MIT; TrueHD:
  [truehd](https://crates.io/crates/truehd), sob a Apache 2.0. DTS é marca da DTS, Inc., sem vínculo com o SharkTV.
- MKV e WebM: [matroska-demuxer](https://crates.io/crates/matroska-demuxer), sob as licenças MIT, Apache 2.0 e
  Zlib, com [correções](vendor/matroska-demuxer/MUDANCAS.md) contra arquivos com defeito.
- `tests/dados` tem arquivos de teste do Saimo TV, sob a licença MIT que os acompanha. O SharkTV não
  tem vínculo com o Saimo TV.

[PolyForm Noncommercial 1.0.0](LICENSE.md): uso, cópia e mudanças livres para fins não comerciais.
