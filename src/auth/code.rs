/*
 * SPDX-FileCopyrightText: 2020 Stalwart Labs LLC <hello@stalw.art>
 *
 * SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-SEL
 */

use crate::auth::token::{OAuthErrorBody, TokenReply, TokenSet};
use crate::auth::{AUTHORIZATION_CODE_GRANT, AuthError, PKCE_METHOD};
use crate::error::{Error, Result};
use crate::jmap::http::HttpClient;
use encodify::base64::URL_SAFE_NO_PAD;
use memchr::memmem;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const CLIENT_CHECK_PATH: &str = "/api/auth/client";
const INVALID_CLIENT: &str = "invalid_client";
const CALLBACK_PATH: &str = "/";
const LOOPBACK_SCHEME: &str = "http://127.0.0.1:";
const SECRET_BYTES: usize = 32;
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
const ACCEPT_POLL: Duration = Duration::from_millis(100);
const MAX_REQUEST_BYTES: usize = 8192;
const HEADER_END: &[u8] = b"\r\n\r\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeEndpoints {
    pub authorization: String,
    pub token: String,
    pub revocation: Option<String>,
    pub issuer: Option<String>,
}

#[derive(Debug)]
pub struct CodeFlow {
    pub authorize_url: String,
    pub expires_at: SystemTime,
    endpoints: CodeEndpoints,
    listener: TcpListener,
    redirect_uri: String,
    client_id: String,
    state: String,
    verifier: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    SignedIn,
    Failed,
    BadRequest,
    NotFound,
}

pub enum Interrupt {
    Nothing,
    Cancel,
    Pasted(String),
}

#[derive(Debug)]
pub enum Callback {
    Ignored(Reply),
    Code(String),
    Failed(Error),
}

#[derive(Clone, Copy)]
enum Param {
    Code,
    State,
    Iss,
    Error,
    ErrorDescription,
}

#[derive(Default)]
struct Params {
    code: Option<String>,
    state: Option<String>,
    iss: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Deserialize)]
struct ClientCheck {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    redirect: bool,
}

impl CodeFlow {
    pub fn start(
        http: &HttpClient,
        endpoints: CodeEndpoints,
        client_id: &str,
        scope: &str,
        resource: Option<&str>,
    ) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let redirect_uri = format!(
            "{LOOPBACK_SCHEME}{}{CALLBACK_PATH}",
            listener.local_addr()?.port()
        );
        let state = random_secret()?;
        let verifier = random_secret()?;
        let challenge = pkce_challenge(&verifier);
        let mut authorize_url = endpoints.authorization.clone();
        authorize_url.push(if authorize_url.contains('?') {
            '&'
        } else {
            '?'
        });
        let query_start = authorize_url.len();
        let mut query = form_urlencoded::Serializer::for_suffix(authorize_url, query_start);
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", scope)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", PKCE_METHOD);
        if let Some(resource) = resource {
            query.append_pair("resource", resource);
        }
        let authorize_url = query.finish();
        check_client(http, authorize_url.get(query_start..).unwrap_or_default())?;
        let expires_at = SystemTime::now()
            .checked_add(SIGN_IN_TIMEOUT)
            .ok_or_else(|| Error::UnexpectedResponse("sign-in deadline out of range".into()))?;
        Ok(CodeFlow {
            authorize_url,
            expires_at,
            endpoints,
            listener,
            redirect_uri,
            client_id: client_id.to_string(),
            state,
            verifier,
        })
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn wait(
        self,
        http: &HttpClient,
        mut interrupt: impl FnMut() -> Interrupt,
    ) -> Result<Option<TokenSet>> {
        let mut buffer = [0u8; MAX_REQUEST_BYTES];
        let header_end = memmem::Finder::new(HEADER_END);
        loop {
            match interrupt() {
                Interrupt::Nothing => {}
                Interrupt::Cancel => return Ok(None),
                Interrupt::Pasted(address) => {
                    return match self.pasted(&address) {
                        Callback::Code(code) => self.exchange(http, &code).map(Some),
                        Callback::Failed(error) => Err(error),
                        Callback::Ignored(_) => Err(AuthError::UnknownReply.into()),
                    };
                }
            }
            if SystemTime::now() >= self.expires_at {
                return Err(AuthError::Expired.into());
            }
            let Ok((stream, _)) = self.listener.accept() else {
                thread::sleep(ACCEPT_POLL);
                continue;
            };
            match self.serve(&stream, &mut buffer, &header_end) {
                Callback::Ignored(_) => {}
                Callback::Code(code) => return self.exchange(http, &code).map(Some),
                Callback::Failed(error) => return Err(error),
            }
        }
    }

    fn pasted(&self, address: &str) -> Callback {
        let address = address.trim();
        let query = address.split_once('?').map_or(address, |(_, query)| query);
        Callback::from_query(query, &self.state, self.endpoints.issuer.as_deref())
    }

    fn serve(
        &self,
        stream: &TcpStream,
        buffer: &mut [u8; MAX_REQUEST_BYTES],
        header_end: &memmem::Finder<'_>,
    ) -> Callback {
        let callback = match read_request_line(stream, buffer, header_end) {
            Ok(line) => Callback::from_request(line, &self.state, self.endpoints.issuer.as_deref()),
            Err(_) => return Callback::Ignored(Reply::BadRequest),
        };
        let reply = match &callback {
            Callback::Ignored(reply) => *reply,
            Callback::Code(_) => Reply::SignedIn,
            Callback::Failed(_) => Reply::Failed,
        };
        let _ = reply.write(stream);
        callback
    }

    fn exchange(&self, http: &HttpClient, code: &str) -> Result<TokenSet> {
        let form = [
            ("grant_type", AUTHORIZATION_CODE_GRANT),
            ("code", code),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("client_id", self.client_id.as_str()),
            ("code_verifier", self.verifier.as_str()),
        ];
        let response = http.post_form_anonymous(&self.endpoints.token, &form)?;
        match TokenReply::read(response, SystemTime::now())? {
            TokenReply::Granted(tokens) => Ok(tokens),
            TokenReply::Refused { body, .. } => Err(body.into_error().into()),
        }
    }
}

impl Callback {
    pub fn from_request(request_line: &str, state: &str, issuer: Option<&str>) -> Self {
        let Some(("GET", rest)) = request_line.split_once(' ') else {
            return Callback::Ignored(Reply::BadRequest);
        };
        let target = rest.split_once(' ').map_or(rest, |(target, _)| target);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path != CALLBACK_PATH {
            return Callback::Ignored(Reply::NotFound);
        }
        Callback::from_query(query, state, issuer)
    }

    pub fn from_query(query: &str, state: &str, issuer: Option<&str>) -> Self {
        let mut params = Params::default();
        for (name, value) in form_urlencoded::parse(query.as_bytes()) {
            let Some(param) = hashify::map!(
                name.as_bytes(),
                Param,
                "code" => Param::Code,
                "state" => Param::State,
                "iss" => Param::Iss,
                "error" => Param::Error,
                "error_description" => Param::ErrorDescription,
            ) else {
                continue;
            };
            if params.slot(*param).replace(value.into_owned()).is_some() {
                return Callback::Ignored(Reply::BadRequest);
            }
        }
        if params.state.as_deref() != Some(state) {
            return Callback::Ignored(Reply::BadRequest);
        }
        if let Some(issuer) = issuer
            && params.iss.as_deref() != Some(issuer)
        {
            return Callback::Failed(
                AuthError::IssuerMismatch {
                    expected: issuer.to_string(),
                    got: params.iss.unwrap_or_default(),
                }
                .into(),
            );
        }
        match params {
            Params {
                error: Some(error),
                error_description,
                ..
            } => Callback::Failed(
                OAuthErrorBody {
                    error,
                    error_description,
                }
                .into_error()
                .into(),
            ),
            Params {
                code: Some(code), ..
            } if !code.is_empty() => Callback::Code(code),
            _ => Callback::Failed(Error::UnexpectedResponse(
                "the sign-in reply carried no code".into(),
            )),
        }
    }
}

impl Params {
    fn slot(&mut self, param: Param) -> &mut Option<String> {
        match param {
            Param::Code => &mut self.code,
            Param::State => &mut self.state,
            Param::Iss => &mut self.iss,
            Param::Error => &mut self.error,
            Param::ErrorDescription => &mut self.error_description,
        }
    }
}

impl Reply {
    const fn status(self) -> &'static str {
        match self {
            Reply::SignedIn | Reply::Failed => "200 OK",
            Reply::BadRequest => "400 Bad Request",
            Reply::NotFound => "404 Not Found",
        }
    }

    const fn body(self) -> &'static str {
        match self {
            Reply::SignedIn => {
                "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Stalwart CLI</title></head><body><p>Sign-in received. You can close this window and return to the terminal.</p></body></html>"
            }
            Reply::Failed => {
                "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Stalwart CLI</title></head><body><p>Sign-in failed. Return to the terminal for details.</p></body></html>"
            }
            Reply::BadRequest => "Bad request",
            Reply::NotFound => "Not found",
        }
    }

    fn write(self, mut stream: &TcpStream) -> io::Result<()> {
        let body = self.body();
        write!(
            stream,
            "HTTP/1.1 {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
            self.status(),
            body.len()
        )?;
        stream.flush()
    }
}

fn read_request_line<'a>(
    mut stream: &TcpStream,
    buffer: &'a mut [u8; MAX_REQUEST_BYTES],
    header_end: &memmem::Finder<'_>,
) -> io::Result<&'a str> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(CONNECTION_TIMEOUT))?;
    let deadline = Instant::now() + CONNECTION_TIMEOUT;
    let mut len = 0;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(ErrorKind::TimedOut)?;
        stream.set_read_timeout(Some(left))?;
        let free = buffer
            .get_mut(len..)
            .filter(|free| !free.is_empty())
            .ok_or(ErrorKind::InvalidData)?;
        let read = stream.read(free)?;
        if read == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let scan_from = len.saturating_sub(HEADER_END.len() - 1);
        len += read;
        let found = buffer
            .get(scan_from..len)
            .is_some_and(|tail| header_end.find(tail).is_some());
        if found {
            break;
        }
    }
    let request = buffer.get(..len).ok_or(ErrorKind::InvalidData)?;
    let line = request
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    str::from_utf8(line).map_err(|_| ErrorKind::InvalidData.into())
}

fn check_client(http: &HttpClient, query: &str) -> Result<()> {
    let mut url = http.resolve(CLIENT_CHECK_PATH);
    url.push('?');
    url.push_str(query);
    let response = http.get_anonymous(&url)?;
    if !response.status().is_success() {
        return Ok(());
    }
    match response.json::<ClientCheck>() {
        Ok(ClientCheck {
            error: Some(error),
            redirect: false,
            ..
        }) if error == INVALID_CLIENT => Err(AuthError::InvalidClient.into()),
        Ok(ClientCheck {
            error: Some(error),
            redirect: false,
            detail,
        }) => Err(AuthError::OAuth {
            error,
            description: detail,
        }
        .into()),
        _ => Ok(()),
    }
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn random_secret() -> Result<String> {
    let mut bytes = [0u8; SECRET_BYTES];
    getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(all(test, stalwart_cli_tests))]
#[rustfmt::skip]
#[path = "../../../cli-tests/unit/src/auth/code/tests.rs"]
mod tests;
