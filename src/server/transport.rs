//! 標準入出力での、メッセージの読み書き。
//!
//! `lsp-server` の読み書きは使わない。知らされた長さの領域を、届く前に確保して落ちる。応答も、いったん
//! [`serde_json::Value`] に組み立てるので、大きなファイルの色分けやアウトラインで、時間とメモリを多く使う。

use std::io::{self, BufRead, Read as _, Write};

use lsp_server::{Message, RequestId};

/// 送るもの。
pub enum Outgoing {
    Message(Message),
    /// 結果を JSON にしてある応答。
    Answer {
        id: RequestId,
        result: String,
    },
}

/// 次のメッセージ。入力が閉じていれば `None`。
///
/// # Errors
///
/// 壊れたメッセージは [`io::ErrorKind::InvalidData`]。続けて、その後ろを読める。
pub fn read(input: &mut impl BufRead) -> io::Result<Option<Message>> {
    let mut length = None;
    loop {
        let mut line = Vec::new();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        if line == b"\r\n" {
            break;
        }
        // 読めない行は飛ばす。
        let line = String::from_utf8_lossy(&line);
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse::<u64>().ok();
        }
    }
    let length = length.ok_or_else(|| invalid("no valid Content-Length"))?;
    let mut body = Vec::new();
    // 届いた分だけ確保する。
    let read = input.take(length).read_to_end(&mut body)?;
    if (read as u64) < length {
        return Ok(None);
    }
    serde_json::from_slice(&body).map(Some).map_err(invalid)
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

impl Outgoing {
    /// # Errors
    ///
    /// 相手が閉じているとき。
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Message(message) => message.write(output),
            Self::Answer { id, result } => {
                let id = serde_json::to_string(id)?;
                let start = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":"#);
                let length = start.len() + result.len() + 1;
                write!(output, "Content-Length: {length}\r\n\r\n{start}{result}}}")?;
                output.flush()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_messages_are_skipped() {
        let sent = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
        let notice = sent(r#"{"jsonrpc":"2.0","method":"a"}"#);
        for broken in [
            sent("{"),
            sent("[1]"),
            "Content-Length: 99999999999999999999999\r\n\r\n".into(),
            "Content-Length: -1\r\n\r\n".into(),
            "Content-Type: a\r\n\r\n".into(),
        ] {
            let input = format!("{broken}{notice}");
            let mut input = input.as_bytes();
            let error = read(&mut input).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{broken}");
            assert!(read(&mut input).unwrap().is_some(), "{broken}");
            assert!(read(&mut input).unwrap().is_none(), "{broken}");
        }
        let mut input = [b"a\n\xff: 1\r\n", notice.as_bytes()].concat();
        input.extend(b"Content-");
        let mut input = &*input;
        assert!(read(&mut input).unwrap().is_some());
        assert!(read(&mut input).unwrap().is_none());
        for huge in ["18446744073709551615", "9999999999999999"] {
            let input = format!("Content-Length: {huge}\r\n\r\n{{}}");
            assert!(read(&mut input.as_bytes()).unwrap().is_none(), "{huge}");
        }
    }

    #[test]
    fn answers_are_written_like_other_messages() {
        for id in [RequestId::from(3), RequestId::from("a\"".to_owned())] {
            let mut written = Vec::new();
            let result = r#"["あ"]"#.into();
            Outgoing::Answer { id, result }.write(&mut written).unwrap();
            let Some(Message::Response(answer)) = read(&mut &*written).unwrap() else {
                panic!("応答でない");
            };
            assert_eq!(answer.response_result.unwrap(), serde_json::json!(["あ"]));
        }
    }
}
