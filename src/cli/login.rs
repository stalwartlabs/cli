/*
 * SPDX-FileCopyrightText: 2020 Stalwart Labs LLC <hello@stalw.art>
 *
 * SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-SEL
 */

use crate::auth::AuthError;
use crate::auth::code::{CodeFlow, Interrupt};
use crate::auth::device::{DeviceFlow, Poll};
use crate::auth::discover::{Discovery, IdpMetadata};
use crate::auth::login::{self, AuthPreference, BasicReason, Flow, LoginStep};
use crate::auth::store::TokenStore;
use crate::auth::token::TokenSet;
use crate::cli::term::open_url;
use crate::error::{Error, Result};
use crate::jmap::credential::{Credential, TokenSession};
use crate::jmap::http::{HttpClient, TlsVerify};
use is_terminal::IsTerminal;
use std::io::{self, BufRead, Read, StderrLock, Write};
use std::mem;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::SystemTime;
use std::{process, thread};

const APP_DIR: &str = "stalwart-cli";
const AUTH_DIR: &str = "auth";
const MAX_PASTED_BYTES: u64 = 8192;

pub fn auth_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join(APP_DIR).join(AUTH_DIR))
}

pub fn token_store(url: &str) -> Option<TokenStore> {
    TokenStore::new(&auth_dir()?, url, process::id()).ok()
}

pub fn stored_credential(url: &str, pref: AuthPreference) -> Result<Option<Credential>> {
    let store = token_store(url);
    let Some(stored) = login::stored_session(store.as_ref(), None, pref, SystemTime::now()) else {
        return Ok(None);
    };
    Credential::oauth(TokenSession { stored, store }).map(Some)
}

pub fn oauth_login(
    url: &str,
    tls: TlsVerify,
    client_id: Option<&str>,
    pref: AuthPreference,
) -> Result<Credential> {
    let store = token_store(url);
    let http = HttpClient::anonymous(url, tls)?;
    let step = login::plan(
        url,
        Discovery::fetch(&http, None),
        pref,
        client_id,
        |endpoint| store.as_ref()?.cached_client(endpoint),
    )?;
    let mut plan = match step {
        LoginStep::OAuth(plan) => plan,
        LoginStep::External {
            issuer,
            client_id,
            scope,
            resource,
        } => {
            let idp = match IdpMetadata::fetch(&http, &issuer) {
                Ok(idp) => idp,
                Err(e) if pref == AuthPreference::Auto => {
                    let reason = BasicReason::Discovery(e.to_string());
                    return Err(unavailable(BasicReason::external(issuer, reason)));
                }
                Err(e) => return Err(e),
            };
            match login::external_plan(&idp, issuer, client_id, scope, resource, pref)? {
                LoginStep::OAuth(plan) => plan,
                LoginStep::Basic { reason } => return Err(unavailable(reason)),
                LoginStep::External { .. } => return Err(AuthError::NoDeviceEndpoint.into()),
            }
        }
        LoginStep::Basic { reason } => return Err(unavailable(reason)),
    };
    let flow = plan.begin(&http, store.as_ref())?;
    let client_id = flow.client_id().to_string();
    let mut err = io::stderr().lock();
    let tokens = match flow {
        Flow::Device(flow) => device_tokens(&http, *flow, &mut err)?,
        Flow::Code(flow) => code_tokens(&http, *flow, &mut err)?,
    };
    let mut stored = plan.session(url, "", &client_id, tokens, SystemTime::now());
    login::resolve_account(&mut stored, url, tls)?;
    if let Some(store) = &store {
        store.save(&stored)?;
    }
    writeln!(err, "Signed in as {}.", stored.account)?;
    Credential::oauth(TokenSession { stored, store })
}

fn device_tokens(
    http: &HttpClient,
    mut flow: DeviceFlow,
    err: &mut StderrLock<'_>,
) -> Result<TokenSet> {
    let grant = &flow.grant;
    writeln!(err, "To sign in, open {}", grant.verification_uri)?;
    writeln!(err, "and enter the code {}", grant.user_code)?;
    if let Some(complete) = &grant.verification_uri_complete {
        writeln!(err, "(or open {complete})")?;
    }
    writeln!(err, "Waiting for approval...")?;
    loop {
        thread::sleep(flow.interval());
        match flow.poll(http)? {
            Poll::Pending | Poll::SlowDown => {}
            Poll::Granted(tokens) => return Ok(tokens),
            Poll::Denied => return Err(AuthError::AccessDenied.into()),
            Poll::Expired => return Err(AuthError::Expired.into()),
        }
    }
}

struct PasteReader {
    pasted: Receiver<String>,
    done: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl PasteReader {
    fn spawn(err: &mut StderrLock<'_>) -> Result<Option<Self>> {
        if !io::stdin().is_terminal() {
            return Ok(None);
        }
        writeln!(
            err,
            "If the browser cannot reach this computer, paste the address it shows after signing in and press Enter."
        )?;
        let (tx, pasted) = mpsc::channel();
        let done = Arc::new(AtomicBool::new(false));
        let reader_done = done.clone();
        let handle = thread::Builder::new().name("paste".into()).spawn(move || {
            read_paste(
                &mut io::stdin().lock().take(MAX_PASTED_BYTES),
                &reader_done,
                &tx,
            )
        })?;
        Ok(Some(PasteReader {
            pasted,
            done,
            handle,
        }))
    }

    fn interrupt(&self) -> Interrupt {
        self.pasted
            .try_recv()
            .map_or(Interrupt::Nothing, Interrupt::Pasted)
    }

    fn finish(self, err: &mut StderrLock<'_>) -> Result<()> {
        if !self.handle.is_finished() {
            self.done.store(true, Ordering::Release);
            writeln!(err, "Press Enter to continue.")?;
        }
        let _ = self.handle.join();
        Ok(())
    }
}

fn read_paste(input: &mut impl BufRead, done: &AtomicBool, pasted: &Sender<String>) {
    let mut line = String::new();
    while input.read_line(&mut line).is_ok_and(|read| read > 0) {
        if done.load(Ordering::Acquire) {
            return;
        }
        if !line.trim().is_empty() {
            let _ = pasted.send(mem::take(&mut line));
            return;
        }
        line.clear();
    }
}

fn code_tokens(http: &HttpClient, flow: CodeFlow, err: &mut StderrLock<'_>) -> Result<TokenSet> {
    writeln!(err, "To sign in, open this link in a browser:")?;
    writeln!(err, "  {}", flow.authorize_url)?;
    let _ = open_url(&flow.authorize_url);
    let reader = PasteReader::spawn(err)?;
    writeln!(err, "Waiting for the browser...")?;
    let waited = flow.wait(http, || {
        reader
            .as_ref()
            .map_or(Interrupt::Nothing, PasteReader::interrupt)
    });
    if let Some(reader) = reader {
        reader.finish(err)?;
    }
    waited?.ok_or_else(|| AuthError::Expired.into())
}

fn unavailable(reason: BasicReason) -> Error {
    Error::DeviceUnavailable(Box::new(reason))
}

#[cfg(all(test, stalwart_cli_tests))]
#[rustfmt::skip]
#[path = "../../../cli-tests/unit/src/cli/login/tests.rs"]
mod tests;
