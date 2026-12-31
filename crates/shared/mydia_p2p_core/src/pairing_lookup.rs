//! Finding a server from its pairing code alone, without Mydia's relay.
//!
//! The server derives an Ed25519 key from the code and publishes a small signed
//! record under it. The player derives the same key from what the user typed,
//! and fetches the record, which carries the server's address sealed under
//! another key from the code. Nobody runs anything for Mydia here: the record is
//! a [pkarr](https://pkarr.org) packet, stored in two public places.
//!
//! - iroh's lookup service (`dns.iroh.link`), where every iroh endpoint already
//!   publishes its own address. HTTPS, so it works in a browser too.
//! - the Mainline DHT that torrent clients share, which has no operator. Native only (UDP).
//!
//! Either one is enough.
//!
//! # Why eight characters
//!
//! Mydia's relay limits guesses per address. Here anybody may look up as many
//! keys as they like, and DHT nodes see the keys they store, so the only bound
//! is the cost of deriving a key from a guess: one Argon2id pass, about 0.12
//! CPU-seconds (measured in `pairing_seal`). Eight characters of 31 symbols are
//! 8.5e11 codes, about 3,200 CPU-years to try, for codes that live five minutes.
//! [`publish`](PairingLookup::publish) refuses shorter ones.
//!
//! The salt carries the UTC day, so that work cannot be done once and kept as a
//! table. The player tries the neighbouring days too, which covers midnight and
//! a clock set to the wrong time zone.

use iroh::address_lookup::{PkarrError, PkarrRelayClient, N0_DNS_PKARR_RELAY_PROD};
use iroh::{Endpoint, EndpointAddr, SecretKey};
use iroh_dns::pkarr::SignedPacket;
use std::time::Duration;
use tokio::sync::mpsc;

use crate::pairing_seal::{self, ClaimPayload, PairingSealError};
use crate::runtime;

/// Codes shorter than this are never published: see the module documentation.
pub const MIN_CODE_LEN: usize = 8;

/// Protocol constants. Changing any of these breaks every existing client.
const SALT_PREFIX: &str = "mydia-pairing-v2/";
const INFO_RECORD: &[u8] = b"mydia/pairing/record/v2";
const INFO_SEAL: &[u8] = b"mydia/pairing/seal/v2";
const RECORD_NAME: &str = "_mydia";
/// A TXT string holds at most 255 bytes, so the seal is split.
const TXT_CHUNK: usize = 250;

const RECORD_TTL: u32 = 30;
const SECONDS_PER_DAY: u64 = 86_400;

/// How many days a code is looked up for: today and its neighbours.
const DAYS: usize = 3;

/// How long [`PairingLookup::publish`] waits for the first place to take the
/// record. The others go on in the background.
const PUBLISH_WAIT: Duration = Duration::from_secs(10);
/// How long one place may take to store a record.
const STORE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long [`PairingLookup::find`] looks before it gives up.
const FIND_TIMEOUT: Duration = Duration::from_secs(12);
/// How much longer it waits for the DHT once the lookup service has said it
/// does not know the code, so a typo is not answered only after a long wait.
const MISS_GRACE: Duration = Duration::from_secs(4);

/// Why a code led nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupError {
    /// The lookup worked, and nobody published this code.
    NotFound,
    /// No place could be asked, so the code may well be right.
    Unavailable(String),
}

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("no server published this code"),
            Self::Unavailable(why) => write!(f, "the code could not be looked up: {why}"),
        }
    }
}

impl std::error::Error for LookupError {}

/// The keys of a code on one day.
struct RecordKeys {
    signer: SecretKey,
    seal: [u8; 32],
}

impl RecordKeys {
    fn derive(code: &str, day: u64) -> Result<Self, PairingSealError> {
        let salt = format!("{SALT_PREFIX}{day}");
        let [signer, seal] =
            pairing_seal::derive_pair(code, salt.as_bytes(), [INFO_RECORD, INFO_SEAL])?;
        Ok(Self {
            signer: SecretKey::from_bytes(&signer),
            seal,
        })
    }

    /// Argon2 takes long enough to stall other tasks, so natively it runs on a
    /// thread of its own. A browser has only the one.
    async fn derive_off_thread(code: &str, day: u64) -> Result<Self, String> {
        #[cfg(not(target_arch = "wasm32"))]
        let keys = {
            let code = code.to_owned();
            runtime::spawn_blocking(move || Self::derive(&code, day))
                .await
                .map_err(|e| e.to_string())?
        };
        #[cfg(target_arch = "wasm32")]
        let keys = std::future::ready(Self::derive(code, day)).await;
        keys.map_err(|e| e.to_string())
    }

    fn index(&self) -> String {
        self.signer.public().to_z32()
    }

    /// The signed record. A packet holds 1000 bytes, which a server with many
    /// network interfaces can outgrow; then the least useful addresses go.
    /// The player finds a server by its relay or iroh's own lookup without them.
    fn pack(&self, payload: &ClaimPayload) -> Result<SignedPacket, String> {
        let mut payload = payload.clone();
        loop {
            let sealed = pairing_seal::seal(&self.seal, &self.index(), &payload)
                .map_err(|e| e.to_string())?;
            let chunks = sealed
                .as_bytes()
                .chunks(TXT_CHUNK)
                .map(String::from_utf8_lossy);
            match SignedPacket::from_txt_strings(&self.signer, RECORD_NAME, chunks, RECORD_TTL) {
                Ok(packet) => return Ok(packet),
                Err(e) => {
                    payload.node_addr =
                        without_one_address(&payload.node_addr).ok_or_else(|| e.to_string())?;
                }
            }
        }
    }

    fn unpack(&self, packet: &SignedPacket) -> Result<ClaimPayload, PairingSealError> {
        let sealed = packet.txt_records(RECORD_NAME).concat();
        pairing_seal::open(&self.seal, &self.index(), &sealed)
    }
}

/// `node_addr` (an `EndpointAddr` JSON) without its last IP address, IPv6 ones
/// first; `None` when there is none left to drop.
fn without_one_address(node_addr: &str) -> Option<String> {
    let mut addr: EndpointAddr = serde_json::from_str(node_addr).ok()?;
    let last = *addr.ip_addrs().max_by_key(|ip| (ip.is_ipv6(), **ip))?;
    addr.addrs.remove(&iroh::TransportAddr::Ip(last));
    serde_json::to_string(&addr).ok()
}

/// Days since the Unix epoch, UTC.
fn today() -> u64 {
    runtime::time::SystemTime::now()
        .duration_since(runtime::time::SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / SECONDS_PER_DAY)
}

/// The places a record is published to and looked up in.
#[derive(Clone)]
pub struct PairingLookup {
    service: PkarrRelayClient,
    /// `None` uses the public DHT's own entry points.
    #[cfg(not(target_arch = "wasm32"))]
    dht_bootstrap: Option<Vec<String>>,
}

impl PairingLookup {
    /// The public ones, over `endpoint`'s own TLS and DNS setup.
    pub(crate) fn public(endpoint: &Endpoint) -> Result<Self, String> {
        Self::with_service(endpoint, N0_DNS_PKARR_RELAY_PROD)
    }

    fn with_service(endpoint: &Endpoint, url: &str) -> Result<Self, String> {
        let url = url.parse().map_err(|e| format!("{url}: {e}"))?;
        #[cfg(not(target_arch = "wasm32"))]
        let service = PkarrRelayClient::new(
            url,
            endpoint.tls_config().clone(),
            endpoint.dns_resolver().map_err(|e| e.to_string())?.clone(),
        );
        #[cfg(target_arch = "wasm32")]
        let service = {
            let _ = endpoint;
            PkarrRelayClient::new(url)
        };
        Ok(Self {
            service,
            #[cfg(not(target_arch = "wasm32"))]
            dht_bootstrap: None,
        })
    }

    /// Publishes where `code` leads. Returns once one place has the record.
    pub async fn publish(&self, code: &str, payload: &ClaimPayload) -> Result<(), String> {
        if pairing_seal::normalize_code(code).len() < MIN_CODE_LEN {
            return Err(format!("a code needs {MIN_CODE_LEN} characters"));
        }
        let keys = RecordKeys::derive_off_thread(code, today()).await?;
        let packet = keys.pack(payload)?;

        let (done, mut outcomes) = mpsc::unbounded_channel();
        self.spawn_stores(&packet, &done);
        drop(done);

        let first_success = async {
            let mut errors = Vec::new();
            while let Some(outcome) = outcomes.recv().await {
                match outcome {
                    Ok(()) => return Ok(()),
                    Err(e) => errors.push(e),
                }
            }
            Err(errors.join("; "))
        };
        runtime::time::timeout(PUBLISH_WAIT, first_success)
            .await
            .unwrap_or_else(|_| Err("timed out".to_owned()))
    }

    fn spawn_stores(
        &self,
        packet: &SignedPacket,
        done: &mpsc::UnboundedSender<Result<(), String>>,
    ) {
        let (service, record, tell) = (self.service.clone(), packet.clone(), done.clone());
        runtime::spawn(async move {
            let stored = match runtime::time::timeout(STORE_TIMEOUT, service.publish(&record)).await
            {
                Ok(stored) => stored.map_err(|e| format!("lookup service: {e}")),
                Err(_) => Err("lookup service: timed out".to_owned()),
            };
            if let Err(e) = &stored {
                tracing::warn!("Pairing code not published to the {e}");
            }
            let _ = tell.send(stored);
        });

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (bootstrap, record, tell) =
                (self.dht_bootstrap.clone(), packet.clone(), done.clone());
            runtime::spawn(async move {
                let put = dht::put(bootstrap.as_deref(), &record);
                let stored = runtime::time::timeout(STORE_TIMEOUT, put)
                    .await
                    .unwrap_or_else(|_| Err("timed out".to_owned()))
                    .map_err(|e| format!("DHT: {e}"));
                if let Err(e) = &stored {
                    tracing::info!("Pairing code not published to the {e}");
                }
                let _ = tell.send(stored);
            });
        }
    }

    /// Where `code` leads, from whichever place answers first.
    pub async fn find(&self, code: &str) -> Result<ClaimPayload, LookupError> {
        if pairing_seal::normalize_code(code).len() < MIN_CODE_LEN {
            return Err(LookupError::NotFound);
        }
        let (tell, mut answers) = mpsc::unbounded_channel();
        // Dropped with this future, which stops the search.
        let mut search = std::pin::pin!(self.search(code, tell));
        let mut searching = true;
        let mut misses = 0;
        let mut errors = Vec::new();
        let mut deadline = runtime::time::Instant::now() + FIND_TIMEOUT;
        loop {
            tokio::select! {
                () = &mut search, if searching => searching = false,
                answer = answers.recv() => match answer {
                    Some(Ok(payload)) => return Ok(payload),
                    Some(Err(LookupError::NotFound)) => {
                        misses += 1;
                        if misses == DAYS {
                            deadline = deadline.min(runtime::time::Instant::now() + MISS_GRACE);
                        }
                    }
                    Some(Err(LookupError::Unavailable(e))) => errors.push(e),
                    None => break,
                },
                () = runtime::time::sleep_until(deadline) => {
                    errors.push("timed out".to_owned());
                    break;
                }
            }
        }
        Err(if misses == DAYS {
            LookupError::NotFound
        } else {
            LookupError::Unavailable(errors.join("; "))
        })
    }

    /// Asks every place for the record of each day the code may be from.
    async fn search(
        &self,
        code: &str,
        tell: mpsc::UnboundedSender<Result<ClaimPayload, LookupError>>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        let dht = match dht::client(self.dht_bootstrap.as_deref()) {
            Ok(dht) => Some(dht),
            Err(e) => {
                let _ = tell.send(Err(LookupError::Unavailable(format!("DHT: {e}"))));
                None
            }
        };

        let today = today();
        let mut asked = Vec::new();
        let days: [u64; DAYS] = [today, today.saturating_sub(1), today + 1];
        for day in days {
            let keys = match RecordKeys::derive_off_thread(code, day).await {
                Ok(keys) => std::sync::Arc::new(keys),
                Err(e) => {
                    let _ = tell.send(Err(LookupError::Unavailable(e)));
                    return;
                }
            };
            {
                let (service, keys, tell) = (self.service.clone(), keys.clone(), tell.clone());
                asked.push(n0_future::task::AbortOnDropHandle::new(runtime::spawn(
                    async move {
                        let _ = tell.send(ask_service(&service, &keys).await);
                    },
                )));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(dht) = dht.clone() {
                let tell = tell.clone();
                asked.push(n0_future::task::AbortOnDropHandle::new(runtime::spawn(
                    async move {
                        let _ = tell.send(ask_dht(&dht, &keys).await);
                    },
                )));
            }
        }
        drop(tell);
        for task in asked {
            let _ = task.await;
        }
    }
}

async fn ask_service(
    service: &PkarrRelayClient,
    keys: &RecordKeys,
) -> Result<ClaimPayload, LookupError> {
    match service.resolve(keys.signer.public()).await {
        Ok(packet) => keys.unpack(&packet).map_err(|_| LookupError::NotFound),
        Err(e) if is_not_found(&e) => Err(LookupError::NotFound),
        Err(e) => Err(LookupError::Unavailable(format!("lookup service: {e}"))),
    }
}

/// Whether iroh's error stands for a 404, which it keeps as the source.
fn is_not_found(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |e| e.source()).any(|e| {
        matches!(
            e.downcast_ref::<PkarrError>(),
            Some(PkarrError::HttpRequest { status, .. }) if status.as_u16() == 404
        )
    })
}

/// A miss on the DHT looks the same as not reaching it, so it never counts as
/// proof that the code is wrong.
#[cfg(not(target_arch = "wasm32"))]
async fn ask_dht(dht: &n0_mainline::Dht, keys: &RecordKeys) -> Result<ClaimPayload, LookupError> {
    match dht::get(dht, keys.signer.public()).await {
        Ok(packet) => keys.unpack(&packet).map_err(|_| LookupError::NotFound),
        Err(e) => Err(LookupError::Unavailable(format!("DHT: {e}"))),
    }
}

/// pkarr's own mapping of a signed packet onto a mutable DHT item (BEP 44): the
/// signature is the same, and the timestamp is the sequence number.
#[cfg(not(target_arch = "wasm32"))]
mod dht {
    use iroh::EndpointId;
    use iroh_dns::pkarr::SignedPacket;
    use n0_mainline::{Dht, MutableItem};

    pub fn client(bootstrap: Option<&[String]>) -> Result<Dht, String> {
        let mut builder = Dht::builder();
        if let Some(nodes) = bootstrap {
            builder.bootstrap(nodes);
        }
        builder.build().map_err(|e| e.to_string())
    }

    pub async fn put(bootstrap: Option<&[String]>, packet: &SignedPacket) -> Result<(), String> {
        let seq = i64::try_from(packet.timestamp().as_micros()).map_err(|e| e.to_string())?;
        let item = MutableItem::new_signed_unchecked(
            *packet.public_key().as_bytes(),
            packet.signature().to_bytes(),
            packet.encoded_packet(),
            seq,
            None,
        );
        client(bootstrap)?
            .put_mutable(item, None)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub async fn get(dht: &Dht, key: EndpointId) -> Result<SignedPacket, String> {
        let item = dht
            .get_mutable_most_recent(key.as_bytes(), None)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("no record")?;
        let mut payload = item.signature().to_vec();
        payload.extend_from_slice(&item.seq().to_be_bytes());
        payload.extend_from_slice(item.value());
        SignedPacket::from_relay_payload(&key, &payload).map_err(|e| e.to_string())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "pairing_lookup_tests.rs"]
mod tests;
