mod collage;
mod koito;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ab_glyph::FontArc;
use axum::{
    Router,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use crate::collage::RenderOptions;
use crate::koito::Period;

struct AppState {
    client: reqwest::Client,
    koito_url: String,
    covers_dir: PathBuf,
    collages_dir: PathBuf,
    cache_ttl: Duration,
    font: Option<FontArc>,
}

#[derive(Debug, Deserialize)]
struct CollageQuery {
    #[serde(default = "default_period")]
    period: Period,
    #[serde(default = "default_size")]
    size: u32,
    labels: Option<String>,
    plays: Option<String>,
    #[serde(default)]
    format: Option<String>,
}

fn default_period() -> Period {
    Period::Month
}

fn default_size() -> u32 {
    3
}

fn parse_flag(v: &Option<String>, default: bool) -> bool {
    match v.as_deref() {
        None => default,
        Some("0") | Some("false") | Some("no") | Some("off") => false,
        Some(_) => true,
    }
}

fn tile_size_for_grid(grid: u32) -> u32 {
    match grid {
        1..=3 => 360,
        4 => 260,
        5 => 220,
        _ => 160,
    }
}

#[tokio::main]
async fn main() {
    let bind_addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let koito_url =
        std::env::var("KOITO_URL").unwrap_or_else(|_| "http://192.168.1.21:4110".into());
    let cache_dir = PathBuf::from(std::env::var("CACHE_DIR").unwrap_or_else(|_| "./cache".into()));
    let cache_ttl_secs: u64 = std::env::var("CACHE_TTL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1800);

    let covers_dir = cache_dir.join("covers");
    let collages_dir = cache_dir.join("collages");
    tokio::fs::create_dir_all(&covers_dir).await.unwrap();
    tokio::fs::create_dir_all(&collages_dir).await.unwrap();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();

    let state = Arc::new(AppState {
        client,
        koito_url,
        covers_dir,
        collages_dir,
        cache_ttl: Duration::from_secs(cache_ttl_secs),
        font: collage::load_font(),
    });

    let app = Router::new()
        .route("/", get(index))
        .route("/collage", get(generate_collage))
        .route("/health", get(|| async { "ok" }))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr).await.unwrap();
    eprintln!("koito-collage listening on http://{bind_addr}");
    axum::serve(listener, app).await.unwrap();
}

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn generate_collage(
    State(state): State<Arc<AppState>>,
    Query(q): Query<CollageQuery>,
) -> Response {
    let grid = q.size.clamp(1, 10);
    let tile_size = tile_size_for_grid(grid);
    let draw_labels = parse_flag(&q.labels, true);
    let draw_plays = parse_flag(&q.plays, true);
    let jpeg = matches!(q.format.as_deref(), Some("jpg") | Some("jpeg"));
    let (ext, content_type) = if jpeg {
        ("jpg", "image/jpeg")
    } else {
        ("png", "image/png")
    };

    let cache_name = format!(
        "albums-{}-{grid}-l{}-p{}-{tile_size}.{ext}",
        q.period.as_str(),
        draw_labels as u8,
        draw_plays as u8
    );
    let cache_path = state.collages_dir.join(cache_name);

    if let Ok(meta) = tokio::fs::metadata(&cache_path).await {
        let fresh = meta
            .modified()
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age < state.cache_ttl);
        if fresh {
            if let Ok(bytes) = tokio::fs::read(&cache_path).await {
                return image_response(bytes, content_type, state.cache_ttl.as_secs());
            }
        }
    }

    let limit = (grid * grid) as usize;
    let prefer_large = tile_size > 300;
    let tiles = match koito::fetch_top_album_tiles(
        &state.client,
        &state.koito_url,
        q.period,
        limit,
        prefer_large,
        &state.covers_dir,
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("Failed to query Koito: {err}"),
            )
                .into_response();
        }
    };

    let font = state.font.clone();
    let opts = RenderOptions {
        grid,
        tile_size,
        draw_labels,
        draw_plays,
        jpeg,
    };

    let rendered =
        tokio::task::spawn_blocking(move || collage::render_grid(&tiles, &opts, font.as_ref()))
            .await;

    match rendered {
        Ok(Ok(bytes)) => {
            let _ = tokio::fs::write(&cache_path, &bytes).await;
            image_response(bytes, content_type, state.cache_ttl.as_secs())
        }
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to render collage: {err}"),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Render task panicked: {err}"),
        )
            .into_response(),
    }
}

fn image_response(bytes: Vec<u8>, content_type: &str, max_age: u64) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CACHE_CONTROL, format!("public, max-age={max_age}")),
        ],
        bytes,
    )
        .into_response()
}

const INDEX_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>koito collage</title>
  <style>
    :root { color-scheme: dark; }
    * { box-sizing: border-box; }
    body {
      margin: 0; padding: 1.5rem 1rem 3rem;
      font-family: system-ui, -apple-system, sans-serif;
      background: #111115; color: #ececf1;
      display: flex; justify-content: center;
    }
    main { width: 100%; max-width: 720px; }
    h1 { font-size: 1.35rem; font-weight: 600; margin: 0 0 1rem; letter-spacing: -0.02em; }
    form {
      display: flex; flex-wrap: wrap; gap: 0.75rem; align-items: end;
      background: #19191f; border: 1px solid #2b2b35; border-radius: 10px;
      padding: 0.9rem; margin-bottom: 1.25rem;
    }
    label.field { display: flex; flex-direction: column; gap: 0.3rem; font-size: 0.8rem; color: #a7a7b3; }
    select, button, a.btn {
      font: inherit; font-size: 0.9rem; border-radius: 7px;
      border: 1px solid #353542; background: #22222b; color: #f3f3f7;
      padding: 0.45rem 0.65rem; text-decoration: none; cursor: pointer;
    }
    label.check { display: flex; align-items: center; gap: 0.4rem; font-size: 0.88rem; padding-bottom: 0.45rem; cursor: pointer; }
    button.primary { background: #e8e8ee; color: #111115; border-color: #e8e8ee; font-weight: 600; }
    .preview {
      background: #19191f; border: 1px solid #2b2b35; border-radius: 10px;
      overflow: hidden; min-height: 240px; display: grid; place-items: center;
    }
    img { width: 100%; height: auto; display: block; }
  </style>
</head>
<body>
  <main>
    <h1>koito collage</h1>
    <form id="controls">
      <label class="field">Period
        <select name="period">
          <option value="day">Day</option>
          <option value="week">Week</option>
          <option value="month" selected>Month</option>
          <option value="year">Year</option>
          <option value="all_time">All time</option>
        </select>
      </label>
      <label class="field">Grid
        <select name="size">
          <option value="2">2×2</option>
          <option value="3" selected>3×3</option>
          <option value="4">4×4</option>
          <option value="5">5×5</option>
          <option value="6">6×6</option>
          <option value="8">8×8</option>
          <option value="10">10×10</option>
        </select>
      </label>
      <label class="field">Format
        <select name="format">
          <option value="png" selected>PNG</option>
          <option value="jpg">JPEG</option>
        </select>
      </label>
      <label class="check"><input type="checkbox" name="labels" checked> Labels</label>
      <label class="check"><input type="checkbox" name="plays" checked> Plays</label>
      <button type="submit" class="primary">Generate</button>
      <a id="download" class="btn" href="/collage?period=month&size=3&labels=1&plays=1&format=png" download="koito-3x3-month.png">Download</a>
    </form>
    <div class="preview">
      <img id="result" alt="Koito album collage" src="/collage?period=month&size=3&labels=1&plays=1&format=png">
    </div>
  </main>
  <script>
    const form = document.getElementById('controls');
    const img = document.getElementById('result');
    const dl = document.getElementById('download');
    form.addEventListener('submit', (e) => {
      e.preventDefault();
      const d = new FormData(form);
      const period = d.get('period');
      const size = d.get('size');
      const format = d.get('format');
      const params = new URLSearchParams({
        period, size, format,
        labels: form.elements.labels.checked ? '1' : '0',
        plays: form.elements.plays.checked ? '1' : '0',
      });
      const url = `/collage?${params}`;
      img.src = url;
      dl.href = url;
      dl.download = `koito-${size}x${size}-${period}.${format}`;
    });
  </script>
</body>
</html>
"#;
