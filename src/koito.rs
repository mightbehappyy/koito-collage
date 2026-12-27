use std::collections::HashSet;
use std::path::Path;

use futures::stream::{self, StreamExt};
use serde::Deserialize;

pub type AppError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    Day,
    Week,
    Month,
    Year,
    AllTime,
}

impl Period {
    pub fn as_str(self) -> &'static str {
        match self {
            Period::Day => "day",
            Period::Week => "week",
            Period::Month => "month",
            Period::Year => "year",
            Period::AllTime => "all_time",
        }
    }
}

#[derive(Debug, Deserialize)]
struct TopAlbumsResponse {
    items: Vec<RankedAlbum>,
}

#[derive(Debug, Deserialize)]
struct RankedAlbum {
    item: AlbumItem,
}

#[derive(Debug, Deserialize)]
struct AlbumItem {
    title: String,
    image: Option<KoitoImages>,
    #[serde(default)]
    artists: Vec<KoitoArtist>,
    #[serde(default)]
    listen_count: u64,
}

#[derive(Debug, Deserialize)]
struct KoitoImages {
    xs: Option<String>,
    small: Option<String>,
    medium: Option<String>,
    large: Option<String>,
    xl: Option<String>,
}

impl KoitoImages {
    fn pick(&self, prefer_large: bool) -> Option<&str> {
        let order = if prefer_large {
            [&self.large, &self.xl, &self.medium, &self.small, &self.xs]
        } else {
            [&self.medium, &self.large, &self.small, &self.xl, &self.xs]
        };
        order.into_iter().flatten().map(String::as_str).next()
    }
}

#[derive(Debug, Deserialize)]
struct KoitoArtist {
    name: String,
}

pub struct AlbumTileData {
    pub image_bytes: Option<Vec<u8>>,
    pub title: String,
    pub artist: String,
    pub listen_count: u64,
}

pub async fn fetch_top_album_tiles(
    client: &reqwest::Client,
    base_url: &str,
    period: Period,
    limit: usize,
    prefer_large: bool,
    covers_dir: &Path,
) -> Result<Vec<AlbumTileData>, AppError> {
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/apis/web/v1/top/albums");

    let resp: TopAlbumsResponse = client
        .get(url)
        .query(&[
            ("limit", limit.to_string()),
            ("period", period.as_str().to_string()),
            ("page", "0".to_string()),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let tiles = stream::iter(resp.items.into_iter().take(limit))
        .map(|entry| {
            let client = client.clone();
            let base = base.to_string();
            let covers_dir = covers_dir.to_path_buf();
            async move {
                let item = entry.item;
                let image_bytes = match item.image.as_ref().and_then(|imgs| imgs.pick(prefer_large))
                {
                    Some(img_path) => {
                        fetch_cover_cached(&client, &base, img_path, &covers_dir)
                            .await
                            .ok()
                    }
                    None => None,
                };

                AlbumTileData {
                    image_bytes,
                    title: item.title,
                    artist: join_unique_artists(&item.artists),
                    listen_count: item.listen_count,
                }
            }
        })
        .buffered(4)
        .collect::<Vec<_>>()
        .await;

    Ok(tiles)
}

async fn fetch_cover_cached(
    client: &reqwest::Client,
    base_url: &str,
    img_path: &str,
    covers_dir: &Path,
) -> Result<Vec<u8>, AppError> {
    let key = sanitize_cache_key(img_path);
    let cache_path = covers_dir.join(key);

    if let Ok(bytes) = tokio::fs::read(&cache_path).await {
        return Ok(bytes);
    }

    let url = if img_path.starts_with("http://") || img_path.starts_with("https://") {
        img_path.to_string()
    } else {
        format!("{base_url}/{}", img_path.trim_start_matches('/'))
    };

    let bytes = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?
        .to_vec();

    let _ = tokio::fs::write(&cache_path, &bytes).await;
    Ok(bytes)
}

fn join_unique_artists(artists: &[KoitoArtist]) -> String {
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for artist in artists {
        let name = artist.name.trim();
        if !name.is_empty() && seen.insert(name) {
            names.push(name);
        }
    }
    names.join(", ")
}

fn sanitize_cache_key(path: &str) -> String {
    path.trim_start_matches('/')
        .replace('/', "_")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect::<String>()
        .replace("..", "_")
}
