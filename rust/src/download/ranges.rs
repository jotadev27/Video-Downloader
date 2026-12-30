//! Download one file over several connections with HTTP byte ranges.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::future::try_join_all;

use super::{Meter, storage_error};
use crate::net::{CONNECTIONS, Failure, Headers, WebClient};

const MIB: u64 = 1024 * 1024;
const MINIMUM_SPLIT_BYTES: u64 = 16 * MIB;
/// Some servers slow down requests larger than this.
const GENTLE_PART_BYTES: u64 = 10 * MIB;
const GENTLE_CONNECTIONS: usize = 4;
const MAX_STALLS: u32 = 5;

/// Return half-open byte ranges that cover the file exactly once.
///
/// ```
/// use video_downloader::download::split_ranges;
/// assert_eq!(split_ranges(10, 4, 100), [(0, 4), (4, 8), (8, 10)]);
/// ```
pub fn split_ranges(total: u64, smallest: u64, largest: u64) -> Vec<(u64, u64)> {
    let part = (total / (CONNECTIONS as u64 * 4)).clamp(smallest, largest.max(smallest)).max(1);
    (0..total.div_ceil(part)).map(|index| (index * part, ((index + 1) * part).min(total))).collect()
}

fn with_range(headers: &Headers, start: u64, end: u64) -> Headers {
    let mut headers = headers.clone();
    headers.push(("Range".into(), format!("bytes={start}-{}", end - 1)));
    headers.push(("Accept-Encoding".into(), "identity".into()));
    headers
}

/// Read `bytes 0-99/500` as (0, 500).
fn content_range(response: &reqwest::Response) -> Option<(u64, u64)> {
    let value = response.headers().get("content-range")?.to_str().ok()?;
    let (bounds, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    Some((bounds.split_once('-')?.0.parse().ok()?, total.parse().ok()?))
}

/// Ask for one byte; only an exact partial answer proves range support.
pub(super) async fn exact_size(client: &WebClient, url: &str, headers: &Headers) -> Result<Option<u64>, Failure> {
    match client.open(0, url, &with_range(headers, 0, 1)).await {
        Ok(response) if response.status() == 206 => {
            Ok(content_range(&response).filter(|(start, _)| *start == 0).map(|(_, total)| total))
        }
        Ok(_) | Err(Failure::Status(416)) => Ok(None),
        Err(failure) => Err(failure),
    }
}

pub(super) async fn fetch(
    client: &WebClient, url: &str, headers: &Headers, size: Option<u64>, gentle: bool, path: &Path, meter: &Meter,
) -> Result<(), Failure> {
    match size {
        Some(size) if size > 0 => {
            let (ranges, connections) = if gentle {
                (split_ranges(size, GENTLE_PART_BYTES, GENTLE_PART_BYTES), GENTLE_CONNECTIONS)
            } else if size >= MINIMUM_SPLIT_BYTES {
                (split_ranges(size, 4 * MIB, 16 * MIB), CONNECTIONS)
            } else {
                (vec![(0, size)], 1)
            };
            fetch_ranges(client, url, headers, size, ranges, connections, path, meter).await
        }
        _ => fetch_whole(client, url, headers, path, meter).await,
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_ranges(
    client: &WebClient, url: &str, headers: &Headers, size: u64, ranges: Vec<(u64, u64)>, connections: usize,
    path: &Path, meter: &Meter,
) -> Result<(), Failure> {
    let file = File::create(path).map_err(storage_error)?;
    file.set_len(size).map_err(storage_error)?;
    meter.set_goal(size);
    let next = AtomicUsize::new(0);
    let (file, next, ranges) = (&file, &next, &ranges);
    try_join_all((0..connections.min(ranges.len())).map(|lane| async move {
        while let Some((start, end)) = ranges.get(next.fetch_add(1, Ordering::Relaxed)).copied() {
            fetch_range(client, lane, url, headers, (start, end, size), file, meter).await?;
        }
        Ok::<_, Failure>(())
    })).await?;
    Ok(())
}

async fn fetch_range(
    client: &WebClient, lane: usize, url: &str, headers: &Headers, (mut start, end, size): (u64, u64, u64),
    file: &File, meter: &Meter,
) -> Result<(), Failure> {
    let mut stalls = 0;
    while start < end {
        let before = start;
        let mut response = client.open(lane, url, &with_range(headers, start, end)).await?;
        // The server changed the file or ignored the range. Never mix versions.
        if response.status() != 206 || content_range(&response) != Some((start, size)) {
            return Err(Failure::Transport);
        }
        while let Ok(Some(chunk)) = response.chunk().await {
            let useful = &chunk[..chunk.len().min((end - start) as usize)];
            write_at(file, useful, start).map_err(storage_error)?;
            start += useful.len() as u64;
            meter.add_bytes(useful.len());
            meter.finish_units(useful.len() as u64);
            if start == end {
                break;
            }
        }
        stalls = if start > before { 0 } else { stalls + 1 };
        if stalls == MAX_STALLS {
            return Err(Failure::Transport);
        }
        if start < end {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn write_at(file: &File, mut data: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        let written = file.seek_write(data, offset)?;
        if written == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        data = &data[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_at(file: &File, data: &[u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, data, offset)
}

/// Read a file from a server without range support.
async fn fetch_whole(client: &WebClient, url: &str, headers: &Headers, path: &Path, meter: &Meter) -> Result<(), Failure> {
    use std::io::Write;
    for _ in 0..3 {
        let mut file = File::create(path).map_err(storage_error)?;
        let mut response = client.open(0, url, headers).await?;
        let expected = response.content_length();
        meter.set_goal(expected.unwrap_or(0));
        let mut received = 0u64;
        let complete = loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    file.write_all(&chunk).map_err(storage_error)?;
                    received += chunk.len() as u64;
                    meter.add_bytes(chunk.len());
                    meter.finish_units(chunk.len() as u64);
                }
                Ok(None) => break received > 0 && expected.is_none_or(|size| size == received),
                Err(_) => break false,
            }
        };
        if complete {
            return Ok(());
        }
        meter.take_back(received);
        meter.begin_again();
    }
    Err(Failure::Transport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn ranges_cover_every_byte_once(total in 1u64..50_000_000, smallest in 1u64..5_000_000) {
            let ranges = split_ranges(total, smallest, 4 * smallest);
            prop_assert_eq!(ranges[0].0, 0);
            prop_assert_eq!(ranges[ranges.len() - 1].1, total);
            prop_assert!(ranges.windows(2).all(|pair| pair[0].1 == pair[1].0));
            prop_assert!(ranges.iter().all(|(start, end)| start < end));
        }
    }

    #[test]
    fn threads_write_their_own_part() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("file");
        let file = File::create(&path).unwrap();
        file.set_len(40).unwrap();
        std::thread::scope(|scope| {
            for part in 0..4u8 {
                let file = &file;
                scope.spawn(move || write_at(file, &[part; 10], u64::from(part) * 10).unwrap());
            }
        });
        let expected: Vec<u8> = (0..4u8).flat_map(|part| [part; 10]).collect();
        assert_eq!(std::fs::read(&path).unwrap(), expected);
    }
}
