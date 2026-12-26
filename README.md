# gql-taso-lsp

A language server for GraphQL, written in Rust. It speaks the
[Language Server Protocol](https://microsoft.github.io/language-server-protocol/) 3.18 over
standard input and output, and does not need Node.js.

It is developed as the GraphQL language server of Taso Code, an IDE. It contains no Taso
Code-specific extensions to the protocol, so other LSP clients can use it too.

## Building

Rust 1.100 or later is required.

```sh
cargo build --locked --profile dist
```

The executable is `target/dist/gql-taso-lsp`. There are no command-line options.

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

The server tests check every message against the official LSP 3.18 meta model. The parser is
compared with the reference implementation, `graphql-js`, by `tools/oracle/syntax.mjs`.

## License

[MIT](LICENSE). The licenses of the included software are in
[`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES) and [`RUST_LICENSES`](RUST_LICENSES).
