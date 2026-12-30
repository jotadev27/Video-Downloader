//! Download the pieces of a stream in parallel and store them in order.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use tokio::sync::OnceCell;
use tokio::task::JoinSet;

use super::{Meter, storage_error};
use crate::media::hls::Segment;
use crate::net::{CONNECTIONS, Failure, Headers, WebClient};

/// Finished pieces kept in memory while an earlier one is still arriving.
const MAX_WAITING: usize = CONNECTIONS * 3;
const MAX_ATTEMPTS: u32 = 5;
const MAX_SEGMENT_BYTES: usize = 512 * 1024 * 1024;

type Keys = Arc<HashMap<String, OnceCell<[u8; 16]>>>;

pub(super) async fn fetch(
    client: &WebClient, segments: Vec<Segment>, headers: &Headers, path: &Path, meter: &Meter,
) -> Result<(), Failure> {
    let mut file = BufWriter::with_capacity(1 << 20, File::create(path).map_err(storage_error)?);
    let keys: Keys = Arc::new(segments.iter().filter_map(|segment| segment.key.as_ref())
        .map(|key| (key.url.clone(), OnceCell::new())).collect());
    let headers = Arc::new(headers.clone());
    meter.set_goal(segments.len() as u64);

    let mut lanes: Vec<usize> = (0..CONNECTIONS).rev().collect();
    let mut running = JoinSet::new();
    let mut waiting: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    let mut pending = segments.into_iter().enumerate().peekable();
    let mut written = 0;
    loop {
        while let Some((index, _)) = pending.peek()
            && *index < written + MAX_WAITING
            && let Some(lane) = lanes.pop()
        {
            let Some((index, segment)) = pending.next() else { break };
            let (client, headers, keys) = (client.clone(), Arc::clone(&headers), Arc::clone(&keys));
            running.spawn(async move { (index, lane, fetch_one(&client, lane, &segment, &headers, &keys).await) });
        }
        let Some(finished) = running.join_next().await else { break };
        let (index, lane, data) = finished.map_err(|_| Failure::Transport)?;
        let data = data?;
        lanes.push(lane);
        meter.add_bytes(data.len());
        meter.finish_units(1);
        waiting.insert(index, data);
        while let Some(data) = waiting.remove(&written) {
            file.write_all(&data).map_err(storage_error)?;
            written += 1;
        }
    }
    file.flush().map_err(storage_error)
}

async fn fetch_one(
    client: &WebClient, lane: usize, segment: &Segment, headers: &Headers, keys: &Keys,
) -> Result<Vec<u8>, Failure> {
    let mut attempt = 0;
    loop {
        match try_fetch(client, lane, segment, headers, keys).await {
            Err(failure @ (Failure::Transport | Failure::Status(500..=599 | 404 | 429))) if attempt + 1 < MAX_ATTEMPTS => {
                // A piece can be briefly missing from one server of a network.
                attempt += if matches!(failure, Failure::Status(404)) { 2 } else { 1 };
                tokio::time::sleep(Duration::from_millis(200 << attempt)).await;
            }
            result => return result,
        }
    }
}

async fn try_fetch(
    client: &WebClient, lane: usize, segment: &Segment, headers: &Headers, keys: &Keys,
) -> Result<Vec<u8>, Failure> {
    let mut fields = headers.clone();
    fields.push(("Accept-Encoding".into(), "identity".into()));
    if let Some((start, length)) = segment.range {
        fields.push(("Range".into(), format!("bytes={start}-{}", (start + length).saturating_sub(1))));
    }
    let mut response = client.open(lane, &segment.url, &fields).await?;
    let expected = response.content_length();
    let whole_file = segment.range.is_some() && response.status() != 206;
    let mut data = Vec::with_capacity(expected.unwrap_or(0).min(64 << 20) as usize);
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Transport)? {
        data.extend_from_slice(&chunk);
        if data.len() > MAX_SEGMENT_BYTES {
            return Err(Failure::Transport);
        }
    }
    if data.is_empty() || expected.is_some_and(|size| size != data.len() as u64) {
        return Err(Failure::Transport);
    }
    if let Some((start, length)) = segment.range {
        if whole_file {
            // The server ignored the range and sent the complete file.
            data = data.get(start as usize..(start + length) as usize).ok_or(Failure::Transport)?.to_vec();
        } else if data.len() as u64 != length {
            return Err(Failure::Transport);
        }
    }
    let Some(key) = &segment.key else { return Ok(data) };
    let secret = keys[&key.url].get_or_try_init(|| async {
        let body = client.read(lane, &key.url, headers, 64).await?;
        <[u8; 16]>::try_from(body.bytes).map_err(|_| Failure::Transport)
    }).await?;
    decrypt(data, secret, &key.iv).ok_or(Failure::Transport)
}

/// Undo AES-128-CBC and its padding.
fn decrypt(mut data: Vec<u8>, key: &[u8; 16], iv: &[u8; 16]) -> Option<Vec<u8>> {
    cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into()).decrypt_padded_mut::<NoPadding>(&mut data).ok()?;
    let padding = usize::from(*data.last()?);
    // Some servers omit the padding; keep their data untouched.
    if (1..=16).contains(&padding) && data[data.len() - padding..].iter().all(|byte| usize::from(*byte) == padding) {
        data.truncate(data.len() - padding);
    }
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::{BlockEncryptMut, block_padding::Pkcs7};

    #[test]
    fn encrypted_pieces_are_restored() {
        let (key, iv) = ([7; 16], [9; 16]);
        for length in [1, 15, 16, 17, 188] {
            let plain: Vec<u8> = (0..length).map(|n| n as u8 | 0x40).collect();
            let hidden = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.into()).encrypt_padded_vec_mut::<Pkcs7>(&plain);
            assert_eq!(decrypt(hidden, &key, &iv).unwrap(), plain);
        }
        assert!(decrypt(vec![0; 15], &key, &iv).is_none());
    }
}
