use std::io;
use std::process::ExitCode;

fn main() -> io::Result<ExitCode> {
    gql_taso_lsp::server::run()
}
