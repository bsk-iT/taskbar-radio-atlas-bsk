//! F9 spike (throwaway, `docs/spikes/vod.md` §F9): anonymous Innertube search + direct stream
//! resolution against the live endpoints. Prints `RESULT` lines, exit 1 on first failure.
//! Usage: `spike_innertube [query] [videoId]` (defaults: a-ha / Never Gonna Give You Up).

use std::io::Read;
use std::time::Duration;

use taskbar_radio_atlas_bsk::{net, yt::Client};

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let query = args.first().map(String::as_str).unwrap_or("a-ha take on me");
    let video_id = args.get(1).map(String::as_str).unwrap_or("dQw4w9WgXcQ");
    let client = Client::new();

    let raw = client.search_response(query)?;
    let tracks = taskbar_radio_atlas_bsk::yt::parse_search_tracks(&raw);
    println!("RESULT search_tracks={}", tracks.len());
    if tracks.is_empty() {
        let text = raw.to_string();
        println!(
            "RESULT debug len={} shelf_hits={} item_hits={} video_hits={}",
            text.len(),
            text.matches("musicShelfRenderer").count(),
            text.matches("musicResponsiveListItemRenderer").count(),
            text.matches("\"videoId\"").count()
        );
        if let Some(idx) = text.find("musicShelfRenderer") {
            let seg: String = text.chars().skip(idx.saturating_sub(40)).take(700).collect();
            println!("RESULT debug_segment={seg}");
        }
    }
    let Some(first) = tracks.first() else {
        return Err("busca sem resultados".into());
    };
    println!(
        "RESULT first_track id={} title={:?} artist={:?} duration={:?}",
        first.video_id, first.title, first.artist, first.duration_secs
    );

    let next = client.next(&first.video_id)?;
    println!("RESULT next_tracks={}", next.len());

    let stream = client.resolve_stream(video_id)?;
    println!(
        "RESULT stream client={} itag={} mime={} kbps={}",
        stream.client_name, stream.itag, stream.mime, stream.bitrate_kbps
    );

    // The minting client's headers must ride the media request (googlevideo checks).
    let mut headers = stream.media_headers;
    headers.push(("Range".to_owned(), "bytes=0-2047".to_owned()));
    let opts = net::Options {
        connect_timeout: Duration::from_secs(10),
        timeout: Duration::from_secs(30),
        max_body: 4_194_304,
        https_only: true,
        headers,
        ..Default::default()
    };
    let mut stream_reader = net::open(&stream.url, &opts).map_err(|e| e.to_string())?;
    let mut head = vec![0u8; 2048];
    let n = stream_reader.reader.read(&mut head).map_err(|e| e.to_string())?;
    println!("RESULT media_status={} bytes_read={}", stream_reader.status, n);
    if n == 0 {
        return Err("stream vazio".into());
    }
    Ok(())
}
