use base64::Engine;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use tauri::{Emitter, Manager, State};

use crate::error::{AppError, AppErrorCode, AppResult};
use crate::library::db::{AssetItem, ProjectInfo};
use crate::matting::MattingModelInfo;
use crate::postprocess;
use crate::providers;
use crate::state::{AppSettings, AppState, ProviderProfile};

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> AppResult<AppSettings> {
    state.reload_settings_from_disk();
    let mut guard = state.settings.lock().unwrap();
    for prof in &mut guard.profiles {
        prof.has_key = state.secrets.has_key(&prof.id) || prof.api_mode == "comfyui";
    }
    Ok(guard.clone())
}

#[tauri::command]
pub fn save_settings(state: State<'_, AppState>, mut new_settings: AppSettings) -> AppResult<AppSettings> {
    if new_settings.profiles.is_empty() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "At least one provider profile is required",
        ));
    }
    for prof in &mut new_settings.profiles {
        prof.has_key = state.secrets.has_key(&prof.id) || prof.api_mode == "comfyui";
    }
    {
        let mut guard = state.settings.lock().unwrap();
        *guard = new_settings;
    }
    state.persist_settings()?;
    get_settings(state)
}

#[tauri::command]
pub fn set_api_key(
    state: State<'_, AppState>,
    profile_id: String,
    api_key: String,
) -> AppResult<AppSettings> {
    state.secrets.set_key(&profile_id, &api_key);
    state.persist_settings()?;
    get_settings(state)
}

#[tauri::command]
pub fn get_api_key(state: State<'_, AppState>, profile_id: String) -> AppResult<String> {
    Ok(state.secrets.get_key(&profile_id).unwrap_or_default())
}

#[tauri::command]
pub fn get_api_key_masked(state: State<'_, AppState>, profile_id: String) -> AppResult<String> {
    if let Some(k) = state.secrets.get_key(&profile_id) {
        let len = k.chars().count();
        if len <= 8 {
            return Ok("••••••••".to_string());
        }
        let prefix: String = k.chars().take(5).collect();
        let suffix: String = k.chars().skip(len - 4).collect();
        Ok(format!("{}••••••{}", prefix, suffix))
    } else {
        Ok(String::new())
    }
}

#[tauri::command]
pub async fn fetch_provider_models(
    state: State<'_, AppState>,
    profile_id: String,
    api_base: String,
    api_key_override: Option<String>,
) -> AppResult<Vec<String>> {
    let api_mode = {
        let guard = state.settings.lock().unwrap();
        guard
            .profiles
            .iter()
            .find(|p| p.id == profile_id)
            .map(|p| p.api_mode.clone())
            .unwrap_or_else(|| "images".to_string())
    };

    let models = if api_mode == "comfyui" {
        let opt_key = match api_key_override.filter(|s| !s.trim().is_empty()) {
            Some(k) => {
                state.secrets.set_key(&profile_id, &k);
                Some(k)
            }
            None => state.secrets.get_key(&profile_id),
        };
        providers::comfyui::fetch_comfy_models(&state.http, &api_base, opt_key.as_deref()).await?
    } else {
        let key = match api_key_override.filter(|s| !s.trim().is_empty()) {
            Some(k) => {
                state.secrets.set_key(&profile_id, &k);
                k
            }
            None => state.secrets.get_key(&profile_id).ok_or_else(|| {
                AppError::new(AppErrorCode::MissingApiKey, "API Key not configured for this profile")
            })?,
        };
        providers::fetch_models(&state.http, &api_base, &key).await?
    };

    {
        let mut guard = state.settings.lock().unwrap();
        if let Some(p) = guard.profiles.iter_mut().find(|p| p.id == profile_id) {
            p.api_base = api_base;
            p.fetched_models = models.clone();
            if p.models.is_empty() {
                if !p.api_model.trim().is_empty() {
                    p.models.push(p.api_model.clone());
                } else if api_mode == "comfyui" {
                    if let Some(first) = models.first() {
                        p.models.push(first.clone());
                        p.api_model = first.clone();
                    }
                }
            }
        }
    }
    state.persist_settings()?;
    Ok(models)
}

#[tauri::command]
pub async fn analyze_comfyui_workflow(
    state: State<'_, AppState>,
    api_base: String,
    raw_content: String,
) -> AppResult<providers::comfyui::ComfyWorkflowAnalysis> {
    providers::comfyui::analyze_comfy_workflow(&state.http, &api_base, &raw_content).await
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratePayload {
    pub profile_id: String,
    pub model: String,
    pub prompt: String,
    #[serde(default)]
    pub archetype: String,
    pub archetype_prompt: String,
    pub style_prompt: String,
    pub project_style_prompt: String,
    pub background_prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    pub size: String,
    pub project: String,
    pub count: usize,
    pub sketch_data_url: Option<String>,
    pub sketch_path: Option<String>,
    #[serde(default)]
    pub pixel_grid_size: Option<u32>,
    #[serde(default)]
    pub pixel_grid_style: Option<String>,
    #[serde(default)]
    pub pixel_auto_snap: Option<bool>,
    #[serde(default)]
    pub pixel_auto_cutout: Option<bool>,
    #[serde(default)]
    pub pixel_palette_colors: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateResponse {
    pub assets: Vec<AssetItem>,
    pub elapsed_ms: u64,
}

#[tauri::command]
pub async fn generate_assets(
    state: State<'_, AppState>,
    payload: GeneratePayload,
) -> AppResult<GenerateResponse> {
    let start_ts = std::time::Instant::now();

    let (api_base, api_mode, model, comfy_cfg) = {
        let guard = state.settings.lock().unwrap();
        let prof = guard
            .profiles
            .iter()
            .find(|p| p.id == payload.profile_id)
            .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "Profile not found"))?;
        let m = if payload.model.trim().is_empty() {
            prof.api_model.clone()
        } else {
            payload.model.trim().to_string()
        };
        (
            prof.api_base.clone(),
            prof.api_mode.clone(),
            m,
            prof.comfy_config.clone(),
        )
    };

    let opt_key = state.secrets.get_key(&payload.profile_id);
    if api_mode != "comfyui" && opt_key.is_none() {
        return Err(AppError::new(
            AppErrorCode::MissingApiKey,
            "Please configure the API Key for the active profile first",
        ));
    }
    let api_key = opt_key.unwrap_or_default();

    // Resolve optional sketch input
    let sketch_bytes = resolve_sketch_input(&payload)?;
    let active_grid_cells = payload.pixel_grid_size.filter(|&g| (8..=256).contains(&g));
    let fallback_prompt = assemble_game_asset_prompt(&payload, sketch_bytes.is_some());

    let batch_count = payload.count.clamp(1, 16);
    let mut created_assets = Vec::new();
    let mut last_err: Option<AppError> = None;

    for _ in 0..batch_count {
        let step_res: AppResult<(Vec<u8>, String, bool)> = async {
            if let Some(grid_cells) = active_grid_cells {
                let (tw, th) = providers::parse_size_dims(&payload.size).unwrap_or((1024, 1024));
                let grid_style =
                    postprocess::PixelGridStyle::from_str_opt(payload.pixel_grid_style.as_deref());
                let (sheet_r, sheet_c) = if payload.archetype == "sprite_sheet" {
                    parse_spritesheet_rc_hint(&payload.archetype_prompt, &payload.prompt)
                } else {
                    (None, None)
                };
                let (guide_png, cols, rows) =
                    postprocess::render_spritesheet_checkerboard_guide_png(
                        tw, th, grid_cells, grid_style, sheet_r, sheet_c, None,
                    )
                    .map_err(|e| AppError::new(AppErrorCode::Internal, e))?;
                let guided_prompt = assemble_guided_pixel_prompt(
                    &payload,
                    sketch_bytes.is_some(),
                    cols,
                    rows,
                    grid_style,
                );
                let (mut raw_bytes, ep) = providers::generate_with_grid_guide(
                    &state.http,
                    &api_mode,
                    &api_base,
                    &api_key,
                    &model,
                    &guided_prompt,
                    &fallback_prompt,
                    &payload.negative_prompt,
                    &payload.size,
                    sketch_bytes.clone(),
                    guide_png,
                    comfy_cfg.as_ref(),
                )
                .await?;
                let mut skip_resize = false;
                if payload.pixel_auto_snap.unwrap_or(true) && !ep.contains("grid-fallback") {
                    if let Ok(mut dyn_img) = image::load_from_memory(&raw_bytes) {
                        if dyn_img.width() != tw || dyn_img.height() != th {
                            dyn_img = fit_image_to_target_size(dyn_img, tw, th);
                        }
                        let do_cutout = payload
                            .pixel_auto_cutout
                            .unwrap_or(grid_style == postprocess::PixelGridStyle::Chroma);
                        let is_tile = payload.archetype == "tile_texture";
                        let (snapped, _native, scols, srows) = postprocess::snap_guided_pixel_art(
                            &dyn_img.to_rgba8(),
                            grid_cells,
                            grid_style,
                            do_cutout,
                            is_tile,
                            payload.pixel_palette_colors,
                        );
                        let mut cur = std::io::Cursor::new(Vec::new());
                        if image::DynamicImage::ImageRgba8(snapped)
                            .write_to(&mut cur, image::ImageFormat::Png)
                            .is_ok()
                        {
                            raw_bytes = cur.into_inner();
                            skip_resize = true;
                        }
                        Ok((
                            raw_bytes,
                            format!("{} [grid-{}x{}]", ep, scols, srows),
                            skip_resize,
                        ))
                    } else {
                        Ok((raw_bytes, ep, skip_resize))
                    }
                } else {
                    Ok((raw_bytes, ep, skip_resize))
                }
            } else if api_mode == "comfyui" {
                let (b, v) = providers::comfyui::generate_via_comfyui(
                    &state.http,
                    &api_base,
                    if api_key.is_empty() { None } else { Some(&api_key) },
                    &model,
                    &fallback_prompt,
                    &payload.negative_prompt,
                    &payload.size,
                    sketch_bytes.clone(),
                    None,
                    comfy_cfg.as_ref(),
                )
                .await?;
                Ok((b, v, false))
            } else if api_mode == "chat" {
                let (b, v) = providers::generate_via_chat(
                    &state.http,
                    &api_base,
                    &api_key,
                    &model,
                    &fallback_prompt,
                    sketch_bytes.clone(),
                )
                .await?;
                Ok((b, v, false))
            } else {
                let (b, v) = providers::generate_via_images(
                    &state.http,
                    &api_base,
                    &api_key,
                    &model,
                    &fallback_prompt,
                    &payload.size,
                    sketch_bytes.clone(),
                )
                .await?;
                Ok((b, v, false))
            }
        }
        .await;

        match step_res {
            Ok((img_bytes, via, skip_resize_on_save)) => {
                let asset = save_generated_image(
                    &state,
                    &img_bytes,
                    &payload.project,
                    &payload.archetype,
                    &payload.prompt,
                    &model,
                    &via,
                    if skip_resize_on_save {
                        None
                    } else {
                        Some(&payload.size)
                    },
                )?;
                created_assets.push(asset);
            }
            Err(err) => {
                eprintln!("[generate_assets] item generation failed: {}", err.message);
                last_err = Some(err);
                break;
            }
        }
    }

    if created_assets.is_empty() {
        if let Some(err) = last_err {
            return Err(err);
        }
    }

    Ok(GenerateResponse {
        assets: created_assets,
        elapsed_ms: start_ts.elapsed().as_millis() as u64,
    })
}

pub(crate) fn parse_spritesheet_rc_hint(a: &str, b: &str) -> (Option<u32>, Option<u32>) {
    let combined = format!("{} {}", a, b).to_ascii_lowercase();
    for pat in [
        ("2x4", (2, 4)),
        ("2×4", (2, 4)),
        ("2 rows by 4 columns", (2, 4)),
        ("2x3", (2, 3)),
        ("2×3", (2, 3)),
        ("2 rows by 3 columns", (2, 3)),
        ("3x3", (3, 3)),
        ("3×3", (3, 3)),
        ("3 rows by 3 columns", (3, 3)),
        ("3x4", (3, 4)),
        ("3×4", (3, 4)),
        ("4x4", (4, 4)),
        ("4×4", (4, 4)),
        ("1x4", (1, 4)),
        ("1×4", (1, 4)),
        ("1x6", (1, 6)),
        ("1×6", (1, 6)),
    ] {
        if combined.contains(pat.0) {
            return (Some((pat.1).0), Some((pat.1).1));
        }
    }
    (None, None)
}

pub(crate) fn assemble_guided_pixel_prompt(
    p: &GeneratePayload,
    has_user_sketch: bool,
    cols: u32,
    rows: u32,
    style: postprocess::PixelGridStyle,
) -> String {
    let layout = if p.archetype == "tile_texture" {
        postprocess::PixelGuideLayout::TileTexture
    } else if p.archetype == "sprite_sheet" {
        let (fr, fc) = parse_spritesheet_rc_hint(&p.archetype_prompt, &p.prompt);
        postprocess::PixelGuideLayout::SpriteSheet {
            frame_rows: fr,
            frame_cols: fc,
        }
    } else {
        postprocess::PixelGuideLayout::SingleSubject
    };
    let header = postprocess::build_checkerboard_guide_prompt_rules_with_layout(
        cols,
        rows,
        style,
        layout,
        has_user_sketch,
        false,
    );
    let mut stripped = p.clone();
    stripped.background_prompt.clear();
    if !stripped.negative_prompt.trim().is_empty() {
        stripped.negative_prompt = stripped
            .negative_prompt
            .split(',')
            .map(str::trim)
            .filter(|tok| {
                let low = tok.to_ascii_lowercase();
                !low.is_empty() && !low.contains("checkerboard") && !low.contains("checkered")
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    let body = assemble_game_asset_prompt_inner(&stripped, has_user_sketch, true);
    format!("{header}\n\n{body}")
}

pub(crate) fn assemble_game_asset_prompt(p: &GeneratePayload, has_sketch: bool) -> String {
    assemble_game_asset_prompt_inner(p, has_sketch, false)
}

fn assemble_game_asset_prompt_inner(
    p: &GeneratePayload,
    has_sketch: bool,
    is_guided_checkerboard: bool,
) -> String {
    let mut parts = Vec::new();
    if has_sketch {
        parts.push("Based on the provided reference/sketch composition and silhouette, render a high-quality game asset:".to_string());
    }
    if !p.prompt.trim().is_empty() {
        parts.push(p.prompt.trim().to_string());
    }
    if !p.archetype_prompt.trim().is_empty() {
        parts.push(p.archetype_prompt.trim().to_string());
    }
    if !p.style_prompt.trim().is_empty() {
        parts.push(p.style_prompt.trim().to_string());
    }
    if !p.project_style_prompt.trim().is_empty() {
        parts.push(format!("Project visual style rules: {}", p.project_style_prompt.trim()));
    }
    if !p.background_prompt.trim().is_empty() {
        let bg = p.background_prompt.trim();
        let bg_upper = bg.to_ascii_uppercase();
        if bg_upper.starts_with("CRITICAL BACKGROUND") || bg_upper.starts_with("BACKGROUND RULE") {
            parts.push(bg.to_string());
        } else {
            parts.push(format!("CRITICAL BACKGROUND RULE: {}", bg));
        }
    }
    if let Some((w, h)) = providers::parse_size_dims(&p.size) {
        let ratio = w as f64 / h as f64;
        let orient = if (ratio - 16.0 / 9.0).abs() < 0.08 {
            "16:9 widescreen landscape"
        } else if (ratio - 9.0 / 16.0).abs() < 0.08 {
            "9:16 vertical portrait"
        } else if ratio > 1.15 {
            "3:2 horizontal landscape"
        } else if ratio < 0.87 {
            "2:3 vertical portrait"
        } else {
            "1:1 square"
        };
        parts.push(format!(
            "Target Canvas Aspect Ratio & Resolution: {} ({}x{}px).",
            orient, w, h
        ));
    }
    let mut neg_terms: Vec<String> = Vec::new();
    if !p.negative_prompt.trim().is_empty() {
        neg_terms.push(p.negative_prompt.trim().to_string());
    }
    if !is_guided_checkerboard {
        let combined_pos = format!("{} {}", p.prompt, p.background_prompt).to_ascii_lowercase();
        let neg_low = p.negative_prompt.to_ascii_lowercase();
        if !combined_pos.contains("checkerboard")
            && !combined_pos.contains("chessboard")
            && !neg_low.contains("checkerboard")
        {
            neg_terms.push(
                "fake transparency checkerboard, gray-and-white checkered grid background"
                    .to_string(),
            );
        }
    }
    if !neg_terms.is_empty() {
        parts.push(format!(
            "STRICT AVOID / NEGATIVE CONSTRAINTS: {}",
            neg_terms.join(", ")
        ));
    }
    parts.join("\n\n")
}

pub(crate) fn resolve_sketch_input(p: &GeneratePayload) -> AppResult<Option<(Vec<u8>, String)>> {
    if let Some(path_str) = p
        .sketch_path
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let path = PathBuf::from(path_str);
        if !path.exists() {
            return Err(AppError::new(
                AppErrorCode::NotFound,
                format!("Sketch/reference image not found: {}", path_str),
            ));
        }
        let bytes = fs::read(&path).map_err(|e| {
            AppError::new(
                AppErrorCode::NotFound,
                format!("Failed to read sketch/reference image '{}': {}", path_str, e),
            )
        })?;
        let mime = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_lowercase())
            .as_deref()
        {
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            _ => "image/png",
        };
        return Ok(Some((bytes, mime.to_string())));
    }
    if let Some(data_url) = p
        .sketch_data_url
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        if let Some(idx) = data_url.find(";base64,") {
            let mime = data_url[..idx]
                .strip_prefix("data:")
                .unwrap_or("image/png")
                .to_string();
            let raw_b64 = &data_url[idx + 8..];
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(raw_b64.trim())
                .map_err(|e| AppError::new(AppErrorCode::InvalidInput, e.to_string()))?;
            return Ok(Some((bytes, mime)));
        } else {
            return Err(AppError::new(
                AppErrorCode::InvalidInput,
                "Invalid sketch_data_url format: expected 'data:<mime>;base64,...'",
            ));
        }
    }
    Ok(None)
}

pub(crate) fn fit_image_to_target_size(img: image::DynamicImage, target_w: u32, target_h: u32) -> image::DynamicImage {
    use image::{ GenericImageView, RgbaImage, imageops::FilterType };
    let sw = img.width();
    let sh = img.height();
    if sw == target_w && sh == target_h {
        return img;
    }
    let src_ratio = sw as f64 / sh.max(1) as f64;
    let dst_ratio = target_w as f64 / target_h.max(1) as f64;
    if (src_ratio - dst_ratio).abs() <= 0.04 {
        return img.resize_exact(target_w, target_h, FilterType::Lanczos3);
    }
    // Preserve subject aspect ratio without distortion; pad margins with corner background color
    let scale = (target_w as f64 / sw as f64).min(target_h as f64 / sh as f64);
    let nw = ((sw as f64 * scale).round() as u32).clamp(1, target_w);
    let nh = ((sh as f64 * scale).round() as u32).clamp(1, target_h);
    let resized = img.resize_exact(nw, nh, FilterType::Lanczos3).to_rgba8();

    let corner_px = img.get_pixel(0, 0);
    let mut canvas = RgbaImage::from_pixel(target_w, target_h, corner_px);
    let ox = ((target_w - nw) / 2) as i64;
    let oy = ((target_h - nh) / 2) as i64;
    image::imageops::overlay(&mut canvas, &resized, ox, oy);
    image::DynamicImage::ImageRgba8(canvas)
}

pub(crate) fn save_generated_image(
    state: &AppState,
    raw_bytes: &[u8],
    project: &str,
    archetype: &str,
    user_prompt: &str,
    model: &str,
    via: &str,
    requested_size: Option<&str>,
) -> AppResult<AssetItem> {
    let proj_clean = sanitize_project_name(project);
    let target_dir = if proj_clean.is_empty() {
        state.library_root.clone()
    } else {
        state.library_root.join(&proj_clean)
    };
    fs::create_dir_all(&target_dir)?;

    let now_dt = chrono::Local::now();
    let ts_str = now_dt.format("%Y%m%d_%H%M%S").to_string();
    let short_uid = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let file_name = format!("{}_{}_gen.png", ts_str, short_uid);
    let file_path = target_dir.join(&file_name);

    // Decode, optionally fit to requested target WxH, and normalize to PNG
    let (width, height) = if let Ok(mut img) = image::load_from_memory(raw_bytes) {
        if let Some(sz) = requested_size {
            if let Some((tw, th)) = providers::parse_size_dims(sz) {
                if img.width() != tw || img.height() != th {
                    img = fit_image_to_target_size(img, tw, th);
                }
            }
        }
        let w = img.width();
        let h = img.height();
        img.save_with_format(&file_path, image::ImageFormat::Png)
            .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;
        (w, h)
    } else {
        fs::write(&file_path, raw_bytes)?;
        image::image_dimensions(&file_path).unwrap_or((1024, 1024))
    };

    let normalized_path = file_path.to_string_lossy().replace('\\', "/");
    let item = AssetItem {
        id: format!("ast_{}_{}", ts_str, short_uid),
        project: proj_clean,
        archetype: if archetype.trim().is_empty() {
            "item_icon".to_string()
        } else {
            archetype.trim().to_string()
        },
        file_path: normalized_path,
        prompt: user_prompt.to_string(),
        model: model.to_string(),
        via: via.to_string(),
        width,
        height,
        created_at: now_dt.timestamp_millis(),
    };

    state.db.insert_asset(&item)?;
    Ok(item)
}

pub fn sanitize_project_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "_all" {
        return String::new();
    }
    trimmed
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(*c, ' ' | '-' | '_' | '·'))
        .take(40)
        .collect::<String>()
        .trim()
        .to_string()
}

#[tauri::command]
pub fn list_projects(state: State<'_, AppState>) -> AppResult<Vec<ProjectInfo>> {
    state.db.list_projects()
}

#[tauri::command]
pub fn upsert_project(
    state: State<'_, AppState>,
    name: String,
    style: String,
    style_prompt: String,
    reference_images: Option<Vec<String>>,
) -> AppResult<Vec<ProjectInfo>> {
    let clean = sanitize_project_name(&name);
    if clean.is_empty() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Project name cannot be empty",
        ));
    }
    let existing = state
        .db
        .list_projects()?
        .into_iter()
        .find(|p| p.name == clean);
    let refs = reference_images
        .unwrap_or_else(|| existing.map(|p| p.reference_images).unwrap_or_default());

    let dir = state.library_root.join(&clean);
    fs::create_dir_all(&dir)?;
    let meta = serde_json::json!({
        "name": clean,
        "style": style,
        "stylePrompt": style_prompt,
        "referenceImages": refs,
    });
    fs::write(
        dir.join("project.json"),
        serde_json::to_string_pretty(&meta).unwrap_or_default(),
    )?;
    state
        .db
        .upsert_project(&clean, &style, &style_prompt, &refs)?;
    state.db.list_projects()
}

#[tauri::command]
pub fn rename_project(
    state: State<'_, AppState>,
    old_name: String,
    new_name: String,
) -> AppResult<Vec<ProjectInfo>> {
    let old_clean = sanitize_project_name(&old_name);
    let new_clean = sanitize_project_name(&new_name);
    if old_clean.is_empty() || new_clean.is_empty() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Project name cannot be empty",
        ));
    }
    let src = state.library_root.join(&old_clean);
    let dst = state.library_root.join(&new_clean);
    if dst.exists() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Target project name already exists",
        ));
    }
    if src.exists() {
        fs::rename(&src, &dst)?;
    } else {
        fs::create_dir_all(&dst)?;
    }
    state
        .db
        .rename_project(&old_clean, &new_clean, &state.library_root)?;
    state.db.list_projects()
}

#[tauri::command]
pub fn list_assets(
    state: State<'_, AppState>,
    project: Option<String>,
    limit: Option<usize>,
) -> AppResult<Vec<AssetItem>> {
    state
        .db
        .list_assets(project.as_deref(), limit.unwrap_or(100))
}

#[tauri::command]
pub fn delete_asset(state: State<'_, AppState>, id: String) -> AppResult<()> {
    if let Some(fp) = state.db.delete_asset(&id)? {
        let _ = fs::remove_file(fp);
    }
    Ok(())
}

#[tauri::command]
pub fn update_asset_archetype(
    state: State<'_, AppState>,
    id: String,
    archetype: String,
) -> AppResult<()> {
    state.db.update_asset_archetype(&id, &archetype)
}

#[tauri::command]
pub fn reveal_in_explorer(file_path: String) -> AppResult<()> {
    let win_path = file_path.replace('/', "\\");
    std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", win_path))
        .spawn()?;
    Ok(())
}

pub(crate) fn read_hydrated_settings_state(state: &AppState) -> AppSettings {
    state.reload_settings_from_disk();
    let mut guard = state.settings.lock().unwrap();
    for prof in &mut guard.profiles {
        prof.has_key = state.secrets.has_key(&prof.id) || prof.api_mode == "comfyui";
    }
    guard.clone()
}

pub(crate) fn build_config_bundle_json(state: &AppState) -> AppResult<String> {
    let settings = read_hydrated_settings_state(state);
    let projects = state.db.list_projects()?;
    let mut exported_profiles = Vec::new();
    for p in &settings.profiles {
        let key = state.secrets.get_key(&p.id).unwrap_or_default();
        exported_profiles.push(serde_json::json!({
            "id": p.id,
            "name": p.name,
            "apiBase": p.api_base,
            "apiKey": key,
            "apiMode": p.api_mode,
            "apiModel": p.api_model,
            "models": p.models,
            "fetchedModels": p.fetched_models,
            "comfyConfig": p.comfy_config,
        }));
    }
    let bundle = serde_json::json!({
        "app": "sketch2asset",
        "version": 3,
        "exportedAt": chrono::Local::now().to_rfc3339(),
        "preferences": {
            "theme": settings.theme,
            "language": settings.language,
            "activeProfileId": settings.active_profile_id,
            "activeProject": settings.active_project,
            "defaultArchetype": settings.default_archetype,
            "defaultStyle": settings.default_style,
            "defaultBackground": settings.default_background,
            "defaultSize": settings.default_size,
            "closeBehavior": settings.close_behavior,
            "decomposeExtDir": settings.decompose_ext_dir,
            "decomposeBackend": settings.decompose_backend,
            "decomposeQuant": settings.decompose_quant,
            "decomposeMirror": settings.decompose_mirror,
        },
        "profiles": exported_profiles,
        "projects": projects,
    });
    serde_json::to_string_pretty(&bundle)
        .map_err(|e| AppError::new(AppErrorCode::Internal, e.to_string()))
}

pub(crate) fn apply_config_bundle_json(
    state: &AppState,
    raw_json: &str,
) -> AppResult<AppSettings> {
    let cleaned = raw_json.trim_start_matches('\u{feff}').trim();
    let val: serde_json::Value = serde_json::from_str(cleaned)
        .map_err(|e| AppError::new(AppErrorCode::InvalidInput, format!("Invalid JSON config: {}", e)))?;
    if !val.is_object() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Configuration file root must be a JSON object",
        ));
    }

    // 1. Restore project presets & style prompts into SQLite
    if let Some(proj_arr) = val.get("projects").and_then(|v| v.as_array()) {
        for p in proj_arr {
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                continue;
            }
            let style = p
                .get("style")
                .and_then(|v| v.as_str())
                .unwrap_or("default");
            let style_prompt = p
                .get("stylePrompt")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let ref_imgs: Vec<String> = p
                .get("referenceImages")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let _ = state.db.upsert_project(name, style, style_prompt, &ref_imgs);
        }
    }

    // 2. Merge / update provider profiles idempotently & restore preferences
    {
        let mut guard = state.settings.lock().unwrap();
        let had_only_empty_default = guard.profiles.len() == 1
            && guard.profiles[0].id == "prof_default"
            && !state.secrets.has_key("prof_default")
            && guard.profiles[0].api_model.trim().is_empty()
            && guard.profiles[0].models.is_empty();

        let mut id_remap: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut first_imported_id: Option<String> = None;

        if let Some(arr) = val.get("profiles").and_then(|v| v.as_array()) {
            for item in arr {
                let src_id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Imported")
                    .to_string();
                let api_base = item
                    .get("apiBase")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let api_key = item
                    .get("apiKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let api_mode = item
                    .get("apiMode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("images")
                    .to_string();
                let api_model = item
                    .get("apiModel")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let models: Vec<String> = item
                    .get("models")
                    .and_then(|v| v.as_array())
                    .map(|m| {
                        m.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let fetched_opt: Option<Vec<String>> = item
                    .get("fetchedModels")
                    .and_then(|v| v.as_array())
                    .map(|m| {
                        m.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    });
                let (enabled_models, fetched_pool) = match fetched_opt {
                    Some(fm) => (models, fm),
                    None => {
                        let enabled = if models.len() > 8 {
                            if api_model.is_empty() {
                                Vec::new()
                            } else {
                                vec![api_model.clone()]
                            }
                        } else {
                            models.clone()
                        };
                        (enabled, models)
                    }
                };
                let comfy_config = item
                    .get("comfyConfig")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());

                let existing_idx = guard.profiles.iter().position(|p| {
                    (!src_id.is_empty() && src_id != "prof_default" && p.id == src_id)
                        || (p.name == name && p.api_base == api_base && p.api_mode == api_mode)
                });

                let target_id = if let Some(idx) = existing_idx {
                    let tid = guard.profiles[idx].id.clone();
                    if !api_key.is_empty() {
                        state.secrets.set_key(&tid, api_key);
                    }
                    let has_key = state.secrets.has_key(&tid) || api_mode == "comfyui";
                    let prev_fetched = guard.profiles[idx].fetched_models.clone();
                    let prev_comfy = guard.profiles[idx].comfy_config.clone();
                    guard.profiles[idx] = ProviderProfile {
                        id: tid.clone(),
                        name,
                        api_base,
                        api_mode,
                        api_model,
                        models: enabled_models,
                        fetched_models: if !fetched_pool.is_empty() {
                            fetched_pool
                        } else {
                            prev_fetched
                        },
                        has_key,
                        comfy_config: comfy_config.or(prev_comfy),
                    };
                    tid
                } else {
                    let tid = if !src_id.is_empty()
                        && src_id != "prof_default"
                        && !guard.profiles.iter().any(|p| p.id == src_id)
                    {
                        src_id.to_string()
                    } else {
                        format!("prof_{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
                    };
                    if !api_key.is_empty() {
                        state.secrets.set_key(&tid, api_key);
                    }
                    let has_key = state.secrets.has_key(&tid) || api_mode == "comfyui";
                    guard.profiles.push(ProviderProfile {
                        id: tid.clone(),
                        name,
                        api_base,
                        api_mode,
                        api_model,
                        models: enabled_models,
                        fetched_models: fetched_pool,
                        has_key,
                        comfy_config,
                    });
                    tid
                };

                if !src_id.is_empty() {
                    id_remap.insert(src_id.to_string(), target_id.clone());
                }
                if first_imported_id.is_none() {
                    first_imported_id = Some(target_id);
                }
            }
        }

        if had_only_empty_default && guard.profiles.len() > 1 {
            guard.profiles.retain(|p| p.id != "prof_default");
        }

        let prefs = val.get("preferences").unwrap_or(&val);
        let str_pref = |key: &str| -> Option<&str> {
            prefs
                .get(key)
                .or_else(|| val.get(key))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };

        if let Some(t) = str_pref("theme") {
            if t == "dark" || t == "light" {
                guard.theme = t.to_string();
            }
        }
        if let Some(lang) = str_pref("language") {
            if lang == "zh-CN" || lang == "en" {
                guard.language = lang.to_string();
            }
        }
        if let Some(ap) = str_pref("activeProject") {
            guard.active_project = ap.to_string();
        }
        if let Some(v) = str_pref("defaultArchetype") {
            guard.default_archetype = v.to_string();
        }
        if let Some(v) = str_pref("defaultStyle") {
            guard.default_style = v.to_string();
        }
        if let Some(v) = str_pref("defaultBackground") {
            guard.default_background = v.to_string();
        }
        if let Some(v) = str_pref("defaultSize") {
            guard.default_size = v.to_string();
        }
        if let Some(v) = str_pref("closeBehavior") {
            if matches!(v, "ask" | "tray" | "exit") {
                guard.close_behavior = v.to_string();
            }
        }
        if let Some(v) = str_pref("decomposeExtDir") {
            guard.decompose_ext_dir = v.to_string();
        }
        if let Some(v) = str_pref("decomposeBackend") {
            if matches!(v, "local" | "comfyui") {
                guard.decompose_backend = v.to_string();
            }
        }
        if let Some(v) = str_pref("decomposeQuant") {
            if matches!(v, "nf4" | "bf16") {
                guard.decompose_quant = v.to_string();
            }
        }
        if let Some(v) = str_pref("decomposeMirror") {
            if matches!(v, "hf-mirror" | "huggingface") {
                guard.decompose_mirror = v.to_string();
            }
        }
        if let Some(req_prof_id) = str_pref("activeProfileId") {
            let mapped = id_remap
                .get(req_prof_id)
                .map(|s| s.as_str())
                .unwrap_or(req_prof_id);
            if guard.profiles.iter().any(|p| p.id == mapped) {
                guard.active_profile_id = mapped.to_string();
            }
        }
        if !guard.profiles.iter().any(|p| p.id == guard.active_profile_id) {
            if let Some(fid) = first_imported_id {
                guard.active_profile_id = fid;
            } else if let Some(first) = guard.profiles.first() {
                guard.active_profile_id = first.id.clone();
            }
        }
    }

    state.persist_settings()?;
    Ok(read_hydrated_settings_state(state))
}

#[tauri::command]
pub fn export_config_bundle(state: State<'_, AppState>) -> AppResult<String> {
    build_config_bundle_json(&state)
}

#[tauri::command]
pub fn import_config_bundle(state: State<'_, AppState>, raw_json: String) -> AppResult<AppSettings> {
    apply_config_bundle_json(&state, &raw_json)
}

#[tauri::command]
pub async fn save_config_bundle_dialog(state: State<'_, AppState>) -> AppResult<Option<String>> {
    let json = build_config_bundle_json(&state)?;
    let default_name = format!(
        "sketch2asset_config_{}.json",
        chrono::Local::now().format("%Y-%m-%d")
    );
    // Use a dedicated fresh OS thread (never a reused Tokio blocking-pool thread that may already
    // have MTA COM initialized by DirectML/ORT), guaranteeing Windows STA IFileSaveDialog works 100%.
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut dialog = rfd::FileDialog::new()
            .set_title("导出 Sketch2Asset 配置文件 / Export Config JSON")
            .add_filter("Sketch2Asset Config (*.json)", &["json"])
            .set_file_name(&default_name);
        if let Some(dir) = dirs::download_dir().or_else(dirs::document_dir) {
            if dir.exists() {
                dialog = dialog.set_directory(dir);
            }
        }
        let _ = tx.send(dialog.save_file());
    });
    let picked = rx
        .await
        .map_err(|e| AppError::new(AppErrorCode::Internal, format!("Dialog channel error: {}", e)))?;

    let Some(mut dest) = picked else {
        return Ok(None);
    };
    if dest.extension().is_none() {
        dest.set_extension("json");
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(&dest, json.as_bytes())?;
    let win_path = dest.to_string_lossy().replace('/', "\\");
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", win_path))
        .spawn();
    Ok(Some(dest.to_string_lossy().replace('\\', "/")))
}

#[tauri::command]
pub async fn pick_and_import_config_bundle(
    state: State<'_, AppState>,
) -> AppResult<Option<AppSettings>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut dialog = rfd::FileDialog::new()
            .set_title("导入 Sketch2Asset 配置文件 / Import Config JSON")
            .add_filter("Sketch2Asset Config (*.json)", &["json"]);
        if let Some(dir) = dirs::download_dir().or_else(dirs::document_dir) {
            if dir.exists() {
                dialog = dialog.set_directory(dir);
            }
        }
        let _ = tx.send(dialog.pick_file());
    });
    let picked = rx
        .await
        .map_err(|e| AppError::new(AppErrorCode::Internal, format!("Dialog channel error: {}", e)))?;

    let Some(src_path) = picked else {
        return Ok(None);
    };
    let raw_json = fs::read_to_string(&src_path).map_err(|e| {
        AppError::new(
            AppErrorCode::Io,
            format!("Failed to read '{}': {}", src_path.display(), e),
        )
    })?;
    let updated = apply_config_bundle_json(&state, &raw_json)?;
    Ok(Some(updated))
}

#[tauri::command]
pub fn list_matting_models(state: State<'_, AppState>) -> AppResult<Vec<MattingModelInfo>> {
    Ok(state.matting.list_models())
}

#[tauri::command]
pub fn delete_matting_model(
    state: State<'_, AppState>,
    model_id: String,
) -> AppResult<Vec<MattingModelInfo>> {
    state.matting.delete_model(&model_id)?;
    Ok(state.matting.list_models())
}

#[tauri::command]
pub fn open_models_folder(state: State<'_, AppState>) -> AppResult<()> {
    let dir = if state.matting.workspace_models_dir.exists() {
        state.matting.workspace_models_dir.clone()
    } else {
        fs::create_dir_all(&state.matting.appdata_models_dir)?;
        state.matting.appdata_models_dir.clone()
    };
    let win_path = dir.to_string_lossy().replace('/', "\\");
    std::process::Command::new("explorer.exe")
        .arg(win_path)
        .spawn()?;
    Ok(())
}

#[tauri::command]
pub async fn download_matting_model(
    state: State<'_, AppState>,
    model_id: String,
) -> AppResult<Vec<MattingModelInfo>> {
    let models = state.matting.list_models();
    let target = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "Unknown matting model ID"))?;

    if target.installed {
        return Ok(state.matting.list_models());
    }

    let dest_dir = {
        fs::create_dir_all(&state.matting.appdata_models_dir)?;
        state.matting.appdata_models_dir.clone()
    };

    let final_path = dest_dir.join(&target.file_name);
    let part_path = dest_dir.join(format!("{}.part", target.file_name));

    let dl_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(900))
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()?;

    let mut last_err = String::from("No download URLs configured");
    let mut downloaded = false;

    for url in &target.urls {
        match dl_client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(bytes) if bytes.len() > 1024 * 1024 => {
                    fs::write(&part_path, &bytes)?;
                    fs::rename(&part_path, &final_path)?;
                    downloaded = true;
                    break;
                }
                Ok(_) => {
                    last_err = format!("Downloaded file from {} was unexpectedly small", url);
                }
                Err(e) => {
                    last_err = e.to_string();
                }
            },
            Ok(resp) => {
                last_err = format!("HTTP {} from {}", resp.status(), url);
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }

    if !downloaded {
        let _ = fs::remove_file(&part_path);
        return Err(AppError::new(
            AppErrorCode::Network,
            format!("Failed to download model '{}': {}", target.name, last_err),
        ));
    }

    Ok(state.matting.list_models())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MattingRequestPayload {
    pub image_data_url: Option<String>,
    pub image_path: Option<String>,
    pub model_id: String,
    pub device: String, // "auto" | "gpu" | "cpu"
    pub enhanced: bool,
    pub choke: u8,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MattingResponsePayload {
    pub image_data_url: String,
    pub width: u32,
    pub height: u32,
    pub provider_info: String,
    pub elapsed_ms: u64,
}

fn decode_data_url_bytes(data_url: &str) -> AppResult<Vec<u8>> {
    if let Some(idx) = data_url.find(";base64,") {
        let raw_b64 = &data_url[idx + 8..];
        base64::engine::general_purpose::STANDARD
            .decode(raw_b64.trim())
            .map_err(|e| AppError::new(AppErrorCode::InvalidInput, e.to_string()))
    } else {
        Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Invalid data URL format",
        ))
    }
}

#[tauri::command]
pub async fn run_ai_matting(
    state: State<'_, AppState>,
    payload: MattingRequestPayload,
) -> AppResult<MattingResponsePayload> {
    let start_ts = std::time::Instant::now();
    let img_bytes = if let Some(ref durl) = payload
        .image_data_url
        .as_ref()
        .filter(|s| !s.trim().is_empty())
    {
        decode_data_url_bytes(durl)?
    } else if let Some(ref p) = payload.image_path.as_ref().filter(|s| !s.trim().is_empty()) {
        fs::read(p)?
    } else {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "No source image provided for AI matting",
        ));
    };

    let dyn_img = image::load_from_memory(&img_bytes)
        .map_err(|e| AppError::new(AppErrorCode::ImageDecode, e.to_string()))?;

    let engine = state.matting.clone();
    let model_id = payload.model_id.clone();
    let device = payload.device.clone();
    let enhanced = payload.enhanced;
    let choke = payload.choke;

    let (rgba_img, provider_info) = tokio::task::spawn_blocking(move || {
        engine.run_matting(&dyn_img, &model_id, &device, enhanced, choke)
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::MattingFailed, e.to_string()))??;

    let (width, height) = rgba_img.dimensions();
    let mut png_buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba_img)
        .write_to(&mut png_buf, image::ImageFormat::Png)
        .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;

    let b64 = base64::engine::general_purpose::STANDARD.encode(png_buf.into_inner());
    Ok(MattingResponsePayload {
        image_data_url: format!("data:image/png;base64,{}", b64),
        width,
        height,
        provider_info,
        elapsed_ms: start_ts.elapsed().as_millis() as u64,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DualBgMattingPayload {
    pub profile_id: String,
    pub model: String,
    pub image_data_url: String,
    #[serde(default)]
    pub second_plate_data_url: Option<String>,
    #[serde(default)]
    pub choke: u8,
}

#[tauri::command]
pub async fn run_dual_bg_matting(
    state: State<'_, AppState>,
    payload: DualBgMattingPayload,
) -> AppResult<MattingResponsePayload> {
    let start_ts = std::time::Instant::now();
    let src_bytes = decode_data_url_bytes(&payload.image_data_url)?;
    let src_dyn = image::load_from_memory(&src_bytes)
        .map_err(|e| AppError::new(AppErrorCode::ImageDecode, e.to_string()))?;
    let (src_w, src_h) = (src_dyn.width(), src_dyn.height());

    let src_is_light = crate::matting::is_light_backdrop_plate(&src_dyn);

    // Ensure first plate is flattened onto solid white/black if it had partial alpha
    let bg_fill = if src_is_light { [255_u8, 255, 255] } else { [0_u8, 0, 0] };
    let src_rgba = src_dyn.to_rgba8();
    let mut flat_plate = image::RgbImage::new(src_w, src_h);
    for (x, y, p) in src_rgba.enumerate_pixels() {
        let a = (p[3] as f32) / 255.0;
        let r = (p[0] as f32 * a + bg_fill[0] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        let g = (p[1] as f32 * a + bg_fill[1] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        let b = (p[2] as f32 * a + bg_fill[2] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        flat_plate.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    let primary_dyn = image::DynamicImage::ImageRgb8(flat_plate);

    let (second_dyn, via_tag) = if let Some(ref sec_url) = payload
        .second_plate_data_url
        .as_ref()
        .filter(|s| !s.trim().is_empty())
    {
        let sec_bytes = decode_data_url_bytes(sec_url)?;
        let img2 = image::load_from_memory(&sec_bytes)
            .map_err(|e| AppError::new(AppErrorCode::ImageDecode, e.to_string()))?;
        (img2, "Dual-Plate Smith-Blinn (Manual)".to_string())
    } else {
        let (api_base, api_mode, model, comfy_cfg) = {
            let guard = state.settings.lock().unwrap();
            let prof = guard
                .profiles
                .iter()
                .find(|p| p.id == payload.profile_id)
                .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "Profile not found"))?;
            let m = if payload.model.trim().is_empty() {
                prof.api_model.clone()
            } else {
                payload.model.trim().to_string()
            };
            (
                prof.api_base.clone(),
                prof.api_mode.clone(),
                m,
                prof.comfy_config.clone(),
            )
        };

        let opt_key = state.secrets.get_key(&payload.profile_id);
        if api_mode != "comfyui" && opt_key.is_none() {
            return Err(AppError::new(
                AppErrorCode::MissingApiKey,
                "Please configure the API Key for the active profile first",
            ));
        }
        let api_key = opt_key.unwrap_or_default();

        let mut plate_png = std::io::Cursor::new(Vec::new());
        primary_dyn
            .write_to(&mut plate_png, image::ImageFormat::Png)
            .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;
        let plate_bytes = plate_png.into_inner();

        let swap_prompt = if src_is_light {
            "Precision Alpha Triangulation Reference Pass: Keep the foreground game asset subject, silhouette, internal white/silver details, semi-transparent glass/smoke/fire/magic glow, colors, lighting, and exact pixel position/scale 100% IDENTICAL to the input image. Replace ONLY the solid light background (including any enclosed background holes) with a completely flat, uniform pure black (#000000) background. Zero relighting, zero vignette, zero floor shadow."
        } else {
            "Precision Alpha Triangulation Reference Pass: Keep the foreground game asset subject, silhouette, internal dark details, semi-transparent glass/smoke/fire/magic glow, colors, lighting, and exact pixel position/scale 100% IDENTICAL to the input image. Replace ONLY the solid dark background (including any enclosed background holes) with a completely flat, uniform pure white (#FFFFFF) background. Zero relighting, zero vignette, zero floor shadow."
        };

        let aspect = (src_w as f32) / (src_h.max(1) as f32);
        let size_str = if aspect > 1.2 {
            "1536x1024"
        } else if aspect < 0.8 {
            "1024x1536"
        } else {
            "1024x1024"
        };

        let (gen_bytes, ep) = if api_mode == "comfyui" {
            providers::comfyui::generate_via_comfyui(
                &state.http,
                &api_base,
                if api_key.is_empty() { None } else { Some(&api_key) },
                &model,
                swap_prompt,
                "",
                size_str,
                Some((plate_bytes, "image/png".to_string())),
                None,
                comfy_cfg.as_ref(),
            )
            .await?
        } else if api_mode == "chat" {
            providers::generate_via_chat(
                &state.http,
                &api_base,
                &api_key,
                &model,
                swap_prompt,
                Some((plate_bytes, "image/png".to_string())),
            )
            .await?
        } else {
            providers::generate_via_images(
                &state.http,
                &api_base,
                &api_key,
                &model,
                swap_prompt,
                size_str,
                Some((plate_bytes, "image/png".to_string())),
            )
            .await?
        };

        let img2 = image::load_from_memory(&gen_bytes)
            .map_err(|e| AppError::new(AppErrorCode::ImageDecode, e.to_string()))?;
        (img2, format!("Smith-Blinn Dual-Plate ({})", ep))
    };

    let choke = payload.choke;
    let rgba_img = tokio::task::spawn_blocking(move || {
        if src_is_light {
            crate::matting::triangulate_dual_bg_rgba(&primary_dyn, &second_dyn, choke)
        } else {
            crate::matting::triangulate_dual_bg_rgba(&second_dyn, &primary_dyn, choke)
        }
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::MattingFailed, e.to_string()))?;

    let (width, height) = rgba_img.dimensions();
    let mut out_buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba_img)
        .write_to(&mut out_buf, image::ImageFormat::Png)
        .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;

    let b64 = base64::engine::general_purpose::STANDARD.encode(out_buf.into_inner());
    Ok(MattingResponsePayload {
        image_data_url: format!("data:image/png;base64,{}", b64),
        width,
        height,
        provider_info: via_tag,
        elapsed_ms: start_ts.elapsed().as_millis() as u64,
    })
}

#[tauri::command]
pub fn read_image_data_url(file_path: String) -> AppResult<String> {
    let path = PathBuf::from(&file_path);
    if !path.exists() {
        return Err(AppError::new(
            AppErrorCode::NotFound,
            format!("File not found: {}", file_path),
        ));
    }
    let bytes = fs::read(&path)?;
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        _ => "image/png",
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(format!("data:{};base64,{}", mime, b64))
}

#[tauri::command]
pub fn save_studio_asset(
    state: State<'_, AppState>,
    image_data_url: String,
    project: String,
    archetype: String,
    prompt_label: Option<String>,
) -> AppResult<AssetItem> {
    let raw_bytes = decode_data_url_bytes(&image_data_url)?;
    let label = prompt_label
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Studio Processed Asset".to_string());
    save_generated_image(
        &state,
        &raw_bytes,
        &project,
        &archetype,
        &label,
        "studio",
        "studio",
        None,
    )
}

#[tauri::command]
pub fn export_studio_png(
    state: State<'_, AppState>,
    image_data_url: String,
    file_name: String,
    reveal: bool,
) -> AppResult<String> {
    let raw_bytes = decode_data_url_bytes(&image_data_url)?;
    let export_dir = dirs::download_dir().unwrap_or_else(|| state.library_root.join("_exports"));
    fs::create_dir_all(&export_dir)?;

    let safe_name: String = file_name
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(*c, '_' | '-' | '.' | ' '))
        .collect();
    let final_name = if safe_name.to_lowercase().ends_with(".png") {
        safe_name
    } else {
        format!("{}.png", safe_name)
    };

    let target_path = export_dir.join(&final_name);
    fs::write(&target_path, &raw_bytes)?;

    if reveal {
        let win_path = target_path.to_string_lossy().replace('/', "\\");
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", win_path))
            .spawn();
    }

    Ok(target_path.to_string_lossy().replace('\\', "/"))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionAnnotationItem {
    pub index: usize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub note: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionEditPayload {
    pub profile_id: String,
    pub model: String,
    pub mode: String, // "visual_guide" | "mask_edit"
    pub original_data_url: String,
    pub guide_data_url: Option<String>,
    pub mask_data_url: Option<String>,
    pub annotations: Vec<RegionAnnotationItem>,
    #[serde(default)]
    pub global_note: String,
    #[serde(default)]
    pub size: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionEditResponse {
    pub image_data_url: String,
    pub via: String,
    pub elapsed_ms: u64,
}

#[tauri::command]
pub async fn run_studio_region_edit(
    state: State<'_, AppState>,
    payload: RegionEditPayload,
) -> AppResult<RegionEditResponse> {
    let start_ts = std::time::Instant::now();

    if payload.annotations.is_empty() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "At least one annotated region is required",
        ));
    }

    let (api_base, api_mode, model, comfy_cfg) = {
        let guard = state.settings.lock().unwrap();
        let prof = guard
            .profiles
            .iter()
            .find(|p| p.id == payload.profile_id)
            .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "Profile not found"))?;
        let m = if payload.model.trim().is_empty() {
            prof.api_model.clone()
        } else {
            payload.model.trim().to_string()
        };
        (
            prof.api_base.clone(),
            prof.api_mode.clone(),
            m,
            prof.comfy_config.clone(),
        )
    };

    let opt_key = state.secrets.get_key(&payload.profile_id);
    if api_mode != "comfyui" && opt_key.is_none() {
        return Err(AppError::new(
            AppErrorCode::MissingApiKey,
            "Please configure the API Key for the active profile first",
        ));
    }
    let api_key = opt_key.unwrap_or_default();

    let orig_bytes = decode_data_url_bytes(&payload.original_data_url)?;
    let guide_bytes = payload
        .guide_data_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(decode_data_url_bytes)
        .transpose()?
        .map(|b| (b, "image/png".to_string()));
    let mask_bytes = payload
        .mask_data_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(decode_data_url_bytes)
        .transpose()?
        .map(|b| (b, "image/png".to_string()));

    let mut region_lines = Vec::new();
    for item in &payload.annotations {
        let note_clean = item.note.trim();
        if !note_clean.is_empty() {
            region_lines.push(format!(
                "- Region #{} (bounding box x={}, y={}, w={}, h={}): {}",
                item.index, item.x, item.y, item.w, item.h, note_clean
            ));
        }
    }

    let mut prompt = if payload.mode == "mask_edit" {
        format!(
            "Inpaint and modify ONLY the masked regions of this game asset according to these instructions:\n{}\nKeep all unmasked areas, art style, lighting, proportions, and background strictly identical.",
            region_lines.join("\n")
        )
    } else {
        format!(
            "Precision Game Asset Region Edit Task:\nImage 1 is the original clean game asset. Image 2 shows numbered colored bounding boxes (#1, #2, ...) marking the exact local regions to modify.\nModify ONLY the numbered regions according to the instructions below, while keeping all unmarked areas, character/object proportions, art style, lighting, and background strictly identical to Image 1:\n{}\nCRITICAL OUTPUT RULE: Output ONLY the final modified clean asset image WITHOUT any colored bounding boxes, border lines, or number tags (#1, #2).",
            region_lines.join("\n")
        )
    };

    if !payload.global_note.trim().is_empty() {
        prompt.push_str(&format!(
            "\nAdditional style/consistency requirement: {}",
            payload.global_note.trim()
        ));
    }

    let size = if payload.size.trim().is_empty() {
        "1024x1024".to_string()
    } else {
        payload.size.trim().to_string()
    };

    let (out_bytes, via) = if api_mode == "comfyui" {
        providers::comfyui::generate_via_comfyui(
            &state.http,
            &api_base,
            if api_key.is_empty() { None } else { Some(&api_key) },
            &model,
            &prompt,
            "",
            &size,
            Some((orig_bytes, "image/png".to_string())),
            if payload.mode == "mask_edit" {
                mask_bytes
            } else {
                guide_bytes
            },
            comfy_cfg.as_ref(),
        )
        .await?
    } else if api_mode == "chat" && payload.mode != "mask_edit" {
        providers::edit_regions_via_chat(
            &state.http,
            &api_base,
            &api_key,
            &model,
            &prompt,
            (orig_bytes, "image/png".to_string()),
            guide_bytes,
        )
        .await?
    } else {
        providers::edit_regions_via_images(
            &state.http,
            &api_base,
            &api_key,
            &model,
            &prompt,
            &size,
            (orig_bytes, "image/png".to_string()),
            guide_bytes,
            if payload.mode == "mask_edit" {
                mask_bytes
            } else {
                None
            },
        )
        .await?
    };

    // Normalize output to PNG data URL
    let png_bytes = if let Ok(img) = image::load_from_memory(&out_bytes) {
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;
        cursor.into_inner()
    } else {
        out_bytes
    };

    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    Ok(RegionEditResponse {
        image_data_url: format!("data:image/png;base64,{}", b64),
        via,
        elapsed_ms: start_ts.elapsed().as_millis() as u64,
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterGeneratePayload {
    pub profile_id: String,
    pub model: String,
    pub sub_mode: String, // "turnaround" | "outfit" | "spritesheet"
    pub prompt: String,
    pub style_prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    pub size: String,
    pub project: String,
    pub archetype: String,
    pub anchor_data_url: Option<String>,
    pub secondary_ref_data_url: Option<String>,
    pub pixel_grid_size: Option<u32>,
    pub pixel_grid_style: Option<String>,
    pub pixel_auto_snap: Option<bool>,
    pub pixel_auto_cutout: Option<bool>,
    pub pixel_palette_colors: Option<u32>,
    pub sheet_rows: Option<u32>,
    pub sheet_cols: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterGenerateResponse {
    pub asset: AssetItem,
    pub image_data_url: String,
    pub via: String,
    pub elapsed_ms: u64,
}

#[tauri::command]
pub async fn generate_character_asset(
    state: State<'_, AppState>,
    payload: CharacterGeneratePayload,
) -> AppResult<CharacterGenerateResponse> {
    let start_ts = std::time::Instant::now();

    let (api_base, api_mode, model, comfy_cfg) = {
        let guard = state.settings.lock().unwrap();
        let prof = guard
            .profiles
            .iter()
            .find(|p| p.id == payload.profile_id)
            .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "Profile not found"))?;
        let m = if payload.model.trim().is_empty() {
            prof.api_model.clone()
        } else {
            payload.model.trim().to_string()
        };
        (
            prof.api_base.clone(),
            prof.api_mode.clone(),
            m,
            prof.comfy_config.clone(),
        )
    };

    let opt_key = state.secrets.get_key(&payload.profile_id);
    if api_mode != "comfyui" && opt_key.is_none() {
        return Err(AppError::new(
            AppErrorCode::MissingApiKey,
            "Please configure the API Key for the active profile first",
        ));
    }
    let api_key = opt_key.unwrap_or_default();

    let anchor_bytes = payload
        .anchor_data_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(decode_data_url_bytes)
        .transpose()?
        .map(|b| (b, "image/png".to_string()));

    let secondary_bytes = payload
        .secondary_ref_data_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(decode_data_url_bytes)
        .transpose()?
        .map(|b| (b, "image/png".to_string()));

    let mut base_prompt_parts = Vec::new();
    if !payload.prompt.trim().is_empty() {
        base_prompt_parts.push(payload.prompt.trim().to_string());
    }
    if !payload.style_prompt.trim().is_empty() {
        base_prompt_parts.push(payload.style_prompt.trim().to_string());
    }

    let mut fallback_parts = base_prompt_parts.clone();
    fallback_parts.push(
        "CRITICAL BACKGROUND RULE: Pure solid flat studio white background (#FFFFFF) only, completely uniform with zero vignette, zero backdrop gradients, zero floor plane, zero ground cast shadow, and no text labels or watermarks.".to_string(),
    );
    let mut fallback_neg_terms = Vec::new();
    if !payload.negative_prompt.trim().is_empty() {
        fallback_neg_terms.push(payload.negative_prompt.trim().to_string());
    }
    if !payload.negative_prompt.to_ascii_lowercase().contains("checkerboard") {
        fallback_neg_terms.push(
            "fake transparency checkerboard, gray-and-white checkered grid background".to_string(),
        );
    }
    fallback_parts.push(format!(
        "STRICT AVOID / NEGATIVE CONSTRAINTS: {}",
        fallback_neg_terms.join(", ")
    ));
    let final_prompt = fallback_parts.join("\n\n");

    let size = if payload.size.trim().is_empty() {
        "1024x1024".to_string()
    } else {
        payload.size.trim().to_string()
    };

    let active_grid_cells = payload.pixel_grid_size.filter(|&g| (16..=256).contains(&g));
    let mut skip_resize_on_save = false;

    let (raw_bytes, via) = if let Some(grid_cells) = active_grid_cells {
        let (tw, th) = providers::parse_size_dims(&size).unwrap_or((1024, 1024));
        let grid_style =
            postprocess::PixelGridStyle::from_str_opt(payload.pixel_grid_style.as_deref());
        let (inferred_r, inferred_c) = parse_spritesheet_rc_hint(&payload.prompt, "");
        let sheet_r = payload.sheet_rows.filter(|&v| v >= 1).or(inferred_r);
        let sheet_c = payload.sheet_cols.filter(|&v| v >= 1).or(inferred_c);
        let is_sheet = payload.sub_mode == "spritesheet" || payload.archetype == "sprite_sheet";

        let pose_overlay_img = if is_sheet {
            secondary_bytes
                .as_ref()
                .and_then(|(b, _)| image::load_from_memory(b).ok())
        } else {
            None
        };
        let (guide_png, cols, rows) = postprocess::render_spritesheet_checkerboard_guide_png(
            tw,
            th,
            grid_cells,
            grid_style,
            if is_sheet { sheet_r } else { None },
            if is_sheet { sheet_c } else { None },
            pose_overlay_img.as_ref(),
        )
        .map_err(|e| AppError::new(AppErrorCode::Internal, e))?;

        let layout = if is_sheet {
            postprocess::PixelGuideLayout::SpriteSheet {
                frame_rows: sheet_r,
                frame_cols: sheet_c,
            }
        } else {
            postprocess::PixelGuideLayout::SingleSubject
        };
        let header = postprocess::build_checkerboard_guide_prompt_rules_with_layout(
            cols,
            rows,
            grid_style,
            layout,
            anchor_bytes.is_some(),
            pose_overlay_img.is_some(),
        );
        let mut guided_parts = vec![header];
        guided_parts.extend(base_prompt_parts);
        if !payload.negative_prompt.trim().is_empty() {
            let cleaned_neg = payload
                .negative_prompt
                .split(',')
                .map(str::trim)
                .filter(|tok| {
                    let low = tok.to_ascii_lowercase();
                    !low.is_empty() && !low.contains("checkerboard") && !low.contains("checkered")
                })
                .collect::<Vec<_>>()
                .join(", ");
            if !cleaned_neg.is_empty() {
                guided_parts.push(format!(
                    "STRICT AVOID / NEGATIVE CONSTRAINTS: {}",
                    cleaned_neg
                ));
            }
        }
        let guided_prompt = guided_parts.join("\n\n");

        let (mut b, mut ep) = providers::generate_with_grid_guide(
            &state.http,
            &api_mode,
            &api_base,
            &api_key,
            &model,
            &guided_prompt,
            &final_prompt,
            &payload.negative_prompt,
            &size,
            anchor_bytes.clone(),
            guide_png,
            comfy_cfg.as_ref(),
        )
        .await?;

        if payload.pixel_auto_snap.unwrap_or(true) && !ep.contains("grid-fallback") {
            if let Ok(mut dyn_img) = image::load_from_memory(&b) {
                if dyn_img.width() != tw || dyn_img.height() != th {
                    dyn_img = fit_image_to_target_size(dyn_img, tw, th);
                }
                let do_cutout = payload
                    .pixel_auto_cutout
                    .unwrap_or(grid_style == postprocess::PixelGridStyle::Chroma);
                let (snapped, _native, scols, srows) = postprocess::snap_guided_pixel_art(
                    &dyn_img.to_rgba8(),
                    grid_cells,
                    grid_style,
                    do_cutout,
                    false,
                    payload.pixel_palette_colors,
                );
                let mut cur = std::io::Cursor::new(Vec::new());
                if image::DynamicImage::ImageRgba8(snapped)
                    .write_to(&mut cur, image::ImageFormat::Png)
                    .is_ok()
                {
                    b = cur.into_inner();
                    skip_resize_on_save = true;
                }
                ep = format!("{} [grid-{}x{}]", ep, scols, srows);
            }
        }
        (b, ep)
    } else if api_mode == "comfyui" {
        providers::comfyui::generate_via_comfyui(
            &state.http,
            &api_base,
            if api_key.is_empty() { None } else { Some(&api_key) },
            &model,
            &final_prompt,
            &payload.negative_prompt,
            &size,
            anchor_bytes,
            secondary_bytes,
            comfy_cfg.as_ref(),
        )
        .await?
    } else if let Some(anchor) = anchor_bytes {
        if secondary_bytes.is_some() {
            // Dual-reference mode (Identity Anchor + Outfit/Pose Reference)
            if api_mode == "chat" {
                providers::edit_regions_via_chat(
                    &state.http,
                    &api_base,
                    &api_key,
                    &model,
                    &final_prompt,
                    anchor,
                    secondary_bytes,
                )
                .await?
            } else {
                providers::edit_regions_via_images(
                    &state.http,
                    &api_base,
                    &api_key,
                    &model,
                    &final_prompt,
                    &size,
                    anchor,
                    secondary_bytes,
                    None,
                )
                .await?
            }
        } else if api_mode == "chat" {
            providers::generate_via_chat(
                &state.http,
                &api_base,
                &api_key,
                &model,
                &final_prompt,
                Some(anchor),
            )
            .await?
        } else {
            providers::generate_via_images(
                &state.http,
                &api_base,
                &api_key,
                &model,
                &final_prompt,
                &size,
                Some(anchor),
            )
            .await?
        }
    } else if api_mode == "chat" {
        providers::generate_via_chat(
            &state.http,
            &api_base,
            &api_key,
            &model,
            &final_prompt,
            None,
        )
        .await?
    } else {
        providers::generate_via_images(
            &state.http,
            &api_base,
            &api_key,
            &model,
            &final_prompt,
            &size,
            None,
        )
        .await?
    };

    let arch = if payload.archetype.trim().is_empty() {
        "character_card"
    } else {
        payload.archetype.trim()
    };

    let _ = skip_resize_on_save;
    let asset = save_generated_image(
        &state,
        &raw_bytes,
        &payload.project,
        arch,
        &format!("[{}] {}", payload.sub_mode.to_uppercase(), payload.prompt.trim()),
        &model,
        &via,
        None,
    )?;

    let png_data_url = read_image_data_url(asset.file_path.clone())?;

    Ok(CharacterGenerateResponse {
        asset,
        image_data_url: png_data_url,
        via,
        elapsed_ms: start_ts.elapsed().as_millis() as u64,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_url: String,
    pub release_notes: String,
    pub published_at: String,
    pub patch_url: Option<String>,
    pub patch_name: Option<String>,
    pub patch_size_bytes: Option<u64>,
}

pub(crate) fn pick_release_patch_asset(
    assets: &[serde_json::Value],
) -> (Option<String>, Option<String>, Option<u64>) {
    let find_suffix = |suffix: &str| -> Option<(String, String, Option<u64>)> {
        for item in assets {
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let url = item
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if name.ends_with(suffix) && !url.is_empty() {
                let size = item.get("size").and_then(|v| v.as_u64());
                return Some((url.to_string(), name.to_string(), size));
            }
        }
        None
    };

    if let Some((u, n, s)) = find_suffix("_Patch_x64.zip").or_else(|| find_suffix("_Portable_x64.zip"))
    {
        (Some(u), Some(n), s)
    } else {
        (None, None, None)
    }
}

pub(crate) fn validate_release_download_url(url: &str) -> AppResult<()> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://github.com/kbkkb/Sketch2Asset/releases/download/")
        || !trimmed.ends_with(".zip")
    {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Invalid update package URL: only official GitHub release .zip assets are allowed",
        ));
    }
    Ok(())
}

pub(crate) fn parse_semver_tuple(s: &str) -> Option<(u64, u64, u64)> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let no_prefix = trimmed.trim_start_matches(['v', 'V']);
    let core = no_prefix.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub(crate) fn is_semver_newer(latest: &str, current: &str) -> bool {
    match (parse_semver_tuple(latest), parse_semver_tuple(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

#[tauri::command]
pub async fn check_app_update(state: State<'_, AppState>) -> AppResult<AppUpdateInfo> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let client = &state.http;
    let url = "https://api.github.com/repos/kbkkb/Sketch2Asset/releases/latest";

    let resp = match client
        .get(url)
        .header("User-Agent", "Sketch2Asset-Desktop")
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        _ => {
            return Ok(AppUpdateInfo {
                current_version: current_version.clone(),
                latest_version: current_version,
                has_update: false,
                release_url: "https://github.com/kbkkb/Sketch2Asset/releases".to_string(),
                release_notes: String::new(),
                published_at: String::new(),
                patch_url: None,
                patch_name: None,
                patch_size_bytes: None,
            });
        }
    };

    let json: serde_json::Value = resp.json().await.unwrap_or_default();

    let tag_name = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let release_url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/kbkkb/Sketch2Asset/releases")
        .to_string();
    let release_notes = json
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let published_at = json
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (patch_url, patch_name, patch_size_bytes) = json
        .get("assets")
        .and_then(|v| v.as_array())
        .map(|arr| pick_release_patch_asset(arr))
        .unwrap_or((None, None, None));

    let clean_tag = tag_name.trim_start_matches(['v', 'V']).trim();
    let has_update = is_semver_newer(&tag_name, &current_version);

    Ok(AppUpdateInfo {
        current_version: current_version.clone(),
        latest_version: if clean_tag.is_empty() {
            current_version
        } else {
            tag_name
        },
        has_update,
        release_url,
        release_notes,
        published_at,
        patch_url,
        patch_name,
        patch_size_bytes,
    })
}

#[tauri::command]
pub async fn apply_app_update(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    download_url: String,
) -> AppResult<()> {
    use std::io::Write;
    #[cfg(target_os = "windows")]
    use std::os::windows::process::CommandExt;

    validate_release_download_url(&download_url)?;

    let current_exe = std::env::current_exe().map_err(|e| {
        AppError::new(
            AppErrorCode::Io,
            format!("Failed to locate current executable: {e}"),
        )
    })?;
    let app_dir = current_exe.parent().ok_or_else(|| {
        AppError::new(AppErrorCode::Io, "Failed to resolve application directory")
    })?;

    // Probe write permission before downloading so UAC-protected directories fail fast with clear advice
    let probe_path = app_dir.join(".s2a_update_probe");
    if let Err(e) = fs::write(&probe_path, b"ok") {
        return Err(AppError::new(
            AppErrorCode::Io,
            format!(
                "当前安装目录不可直接写入 ({e})，请点击「前往 GitHub 下载」使用安装器升级。"
            ),
        ));
    }
    let _ = fs::remove_file(&probe_path);

    let staging_dir = std::env::temp_dir().join(format!(
        "sketch2asset_update_{}",
        uuid::Uuid::new_v4().simple()
    ));
    let extracted_dir = staging_dir.join("extracted");
    fs::create_dir_all(&extracted_dir).map_err(|e| {
        AppError::new(AppErrorCode::Io, format!("Failed to create staging dir: {e}"))
    })?;
    let zip_path = staging_dir.join("patch.zip");

    let _ = app.emit(
        "app-update-progress",
        serde_json::json!({ "stage": "downloading", "downloaded": 0u64, "total": 0u64, "percent": 0u8 }),
    );

    let mut resp = state
        .http
        .get(download_url.trim())
        .header("User-Agent", "Sketch2Asset-Desktop")
        .send()
        .await
        .map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            AppError::new(AppErrorCode::Network, format!("Download failed: {e}"))
        })?;

    if !resp.status().is_success() {
        let code = resp.status();
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(AppError::new(
            AppErrorCode::Network,
            format!("Download failed with HTTP status {code}"),
        ));
    }

    let total_bytes = resp.content_length().unwrap_or(0);
    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;

    {
        let mut out_file = fs::File::create(&zip_path).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            AppError::new(AppErrorCode::Io, format!("Failed to create patch file: {e}"))
        })?;
        while let Some(chunk) = resp.chunk().await.map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            AppError::new(AppErrorCode::Network, format!("Stream interrupted: {e}"))
        })? {
            out_file.write_all(&chunk).map_err(|e| {
                let _ = fs::remove_dir_all(&staging_dir);
                AppError::new(AppErrorCode::Io, format!("Failed to write patch file: {e}"))
            })?;
            downloaded += chunk.len() as u64;
            let pct = if total_bytes > 0 {
                ((downloaded.saturating_mul(100)) / total_bytes).min(99) as u8
            } else {
                0
            };
            if pct != last_pct || total_bytes == 0 {
                last_pct = pct;
                let _ = app.emit(
                    "app-update-progress",
                    serde_json::json!({
                        "stage": "downloading",
                        "downloaded": downloaded,
                        "total": total_bytes,
                        "percent": pct
                    }),
                );
            }
        }
    }

    let _ = app.emit(
        "app-update-progress",
        serde_json::json!({ "stage": "extracting", "downloaded": downloaded, "total": total_bytes, "percent": 100u8 }),
    );

    // Extract safely via pure-Rust zip crate
    let zip_file = fs::File::open(&zip_path).map_err(|e| {
        let _ = fs::remove_dir_all(&staging_dir);
        AppError::new(AppErrorCode::Io, format!("Failed to open patch archive: {e}"))
    })?;
    let mut archive = zip::ZipArchive::new(zip_file).map_err(|e| {
        let _ = fs::remove_dir_all(&staging_dir);
        AppError::new(AppErrorCode::InvalidInput, format!("Corrupted patch archive: {e}"))
    })?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            AppError::new(AppErrorCode::Io, format!("Failed to read zip entry: {e}"))
        })?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let dest = extracted_dir.join(rel_path);
        if entry.is_dir() {
            let _ = fs::create_dir_all(&dest);
        } else {
            if let Some(parent) = dest.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut outfile = fs::File::create(&dest).map_err(|e| {
                let _ = fs::remove_dir_all(&staging_dir);
                AppError::new(AppErrorCode::Io, format!("Failed to extract file: {e}"))
            })?;
            std::io::copy(&mut entry, &mut outfile).map_err(|e| {
                let _ = fs::remove_dir_all(&staging_dir);
                AppError::new(AppErrorCode::Io, format!("Failed to write extracted file: {e}"))
            })?;
        }
    }

    let new_exe = extracted_dir.join("Sketch2Asset.exe");
    let exe_meta = fs::metadata(&new_exe).map_err(|_| {
        let _ = fs::remove_dir_all(&staging_dir);
        AppError::new(
            AppErrorCode::InvalidInput,
            "Patch archive does not contain Sketch2Asset.exe",
        )
    })?;
    if exe_meta.len() < 1_000_000 {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Extracted Sketch2Asset.exe appears incomplete",
        ));
    }

    let _ = app.emit(
        "app-update-progress",
        serde_json::json!({ "stage": "applying", "downloaded": downloaded, "total": total_bytes, "percent": 100u8 }),
    );

    #[cfg(target_os = "windows")]
    {
        let script_path = staging_dir.join("apply_update.cmd");
        let extracted_str = extracted_dir.to_string_lossy();
        let app_dir_str = app_dir.to_string_lossy();
        let current_exe_str = current_exe.to_string_lossy();
        let staging_str = staging_dir.to_string_lossy();

        let script = format!(
            "@echo off\r\nchcp 65001 >nul\r\ntimeout /t 1 /nobreak >nul\r\ntaskkill /F /IM sketch2asset-mcp.exe >nul 2>&1\r\nrobocopy \"{extracted_str}\" \"{app_dir_str}\" /E /IS /IT /R:20 /W:1 >nul\r\nstart \"\" \"{current_exe_str}\"\r\ntimeout /t 2 /nobreak >nul\r\nrmdir /s /q \"{staging_str}\" >nul 2>&1\r\nexit /b 0\r\n"
        );
        fs::write(&script_path, script.as_bytes()).map_err(|e| {
            AppError::new(AppErrorCode::Io, format!("Failed to write update script: {e}"))
        })?;

        const CREATE_NO_WINDOW: u32 = 0x08000000;
        std::process::Command::new("cmd")
            .args(["/C", &script_path.to_string_lossy()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| {
                AppError::new(AppErrorCode::Io, format!("Failed to launch updater: {e}"))
            })?;

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        app.exit(0);
    }

    Ok(())
}

#[tauri::command]
pub fn open_external_url(url: String) -> AppResult<()> {
    let trimmed = url.trim();
    if (!trimmed.starts_with("https://") && !trimmed.starts_with("http://"))
        || trimmed.chars().any(|c| c.is_control() || c == '"')
    {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Invalid external URL",
        ));
    }

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .spawn()
            .map_err(|e| AppError::new(AppErrorCode::Io, format!("Failed to open browser: {e}")))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| AppError::new(AppErrorCode::Io, format!("Failed to open browser: {e}")))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| AppError::new(AppErrorCode::Io, format!("Failed to open browser: {e}")))?;
    }
    Ok(())
}

#[tauri::command]
pub fn get_library_revision(state: State<'_, AppState>) -> AppResult<String> {
    state.db.get_revision_token()
}

#[tauri::command]
pub fn get_decompose_status(state: State<'_, AppState>) -> crate::decompose::DecomposeEnvStatus {
    crate::decompose::get_decompose_env_status(state.inner())
}

#[tauri::command]
pub async fn pick_decompose_dir(initial_dir: Option<String>) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        crate::decompose::pick_directory_native(initial_dir.as_deref())
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub fn set_decompose_dir(
    state: State<'_, AppState>,
    dir_path: String,
) -> AppResult<crate::decompose::DecomposeEnvStatus> {
    crate::decompose::set_decompose_extension_dir(state.inner(), dir_path)
}

#[tauri::command]
pub async fn install_decompose_extension(
    app: tauri::AppHandle,
    target_dir: String,
    quant_mode: String,
    mirror: String,
    pypi_mirror: Option<String>,
) -> AppResult<crate::decompose::DecomposeEnvStatus> {
    crate::decompose::install_decompose_extension(app, target_dir, quant_mode, mirror, pypi_mirror)
        .await
}

#[tauri::command]
pub fn cancel_decompose_install() {
    crate::decompose::cancel_decompose_install();
}

#[tauri::command]
pub fn cancel_mcp_task(state: State<'_, AppState>, task_id: String) -> bool {
    state.cancel_mcp_task(&task_id)
}

#[tauri::command]
pub fn cancel_decompose_run(state: State<'_, AppState>) {
    crate::decompose::cancel_decompose_run();
    state.cancel_all_decompose_mcp_tasks();
}

#[tauri::command]
pub fn save_decompose_layers(
    manifest_path: String,
    layers: Vec<crate::decompose::DecomposeLayerInfo>,
) -> AppResult<()> {
    crate::decompose::save_decompose_layers_state(&manifest_path, layers)
}

#[tauri::command]
pub async fn split_decompose_layer(
    app: tauri::AppHandle,
    manifest_path: String,
    layers: Vec<crate::decompose::DecomposeLayerInfo>,
    layer_id: String,
    mode: String,
) -> AppResult<crate::decompose::DecomposeJobResult> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::decompose::split_decompose_layer(
            state.inner(),
            &manifest_path,
            layers,
            &layer_id,
            &mode,
        )
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?
}

#[tauri::command]
pub fn uninstall_decompose_extension(
    state: State<'_, AppState>,
) -> AppResult<crate::decompose::DecomposeEnvStatus> {
    crate::decompose::uninstall_decompose_extension(state.inner())
}

#[tauri::command]
pub async fn run_decompose_character(
    app: tauri::AppHandle,
    opts: crate::decompose::RunDecomposeOptions,
) -> AppResult<crate::decompose::DecomposeJobResult> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut clean_opts = opts;
        let mut tmp_upload_file: Option<PathBuf> = None;

        // Decode data URLs (PNG/JPEG/WebP) from memory and re-encode as valid PNG so `image::open` never fails on extension mismatch
        if clean_opts.input_path.trim().starts_with("data:image/") {
            let bytes = decode_data_url_bytes(&clean_opts.input_path)?;
            let dyn_img = image::load_from_memory(&bytes).map_err(|e| {
                AppError::new(
                    AppErrorCode::ImageDecode,
                    format!("无法解码上传的本地立绘图片: {e}"),
                )
            })?;
            let tmp_src = std::env::temp_dir().join(format!(
                "s2a_decompose_src_{}.png",
                uuid::Uuid::new_v4().simple()
            ));
            dyn_img
                .save_with_format(&tmp_src, image::ImageFormat::Png)
                .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;
            clean_opts.input_path = tmp_src.to_string_lossy().to_string();
            tmp_upload_file = Some(tmp_src);
        }

        let res_val = clean_opts.resolution.unwrap_or(1024).clamp(768, 1536);
        let steps_val = clean_opts.steps.unwrap_or(20).clamp(10, 50);
        let cool_val = clean_opts.cool_ms.unwrap_or(60).min(500);
        let active_proj = clean_opts
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| state.settings.lock().unwrap().active_project.clone());
        let ui_task_id = format!("ui_decompose_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);

        if let Err(cur) = state.try_start_decompose_tracker(crate::state::DecomposeJobTracker {
            task_id: ui_task_id.clone(),
            status: "running".to_string(),
            input_path: clean_opts.input_path.clone(),
            project: active_proj,
            resolution: res_val,
            steps: steps_val,
            cool_ms: cool_val,
            stage: "prepare".to_string(),
            percent: 1,
            message: "正在初始化拆图任务...".to_string(),
            started_at_ms: chrono::Utc::now().timestamp_millis(),
            finished_at_ms: None,
            error: None,
            result: None,
        }) {
            if let Some(tmp) = tmp_upload_file {
                let _ = fs::remove_file(tmp);
            }
            return Err(AppError::new(
                AppErrorCode::InvalidInput,
                format!("已有拆图任务正在运行中 ({})，请等待完成或先点击中止", cur.task_id),
            ));
        }

        let run_res = crate::decompose::run_decompose_blocking(Some(&app), state.inner(), clean_opts);
        if let Some(tmp) = tmp_upload_file {
            let _ = fs::remove_file(tmp);
        }

        match &run_res {
            Ok(job) => {
                state.finish_decompose_tracker(&ui_task_id, "completed", Some(job.clone()), None);
            }
            Err(e) => {
                let st_label = if e.code == AppErrorCode::Cancelled {
                    "cancelled"
                } else {
                    "failed"
                };
                state.finish_decompose_tracker(&ui_task_id, st_label, None, Some(e.message.clone()));
            }
        }
        run_res
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?
}

#[tauri::command]
pub fn list_decompose_history(
    state: State<'_, AppState>,
) -> Vec<crate::decompose::DecomposeHistoryItem> {
    crate::decompose::list_decompose_history(state.inner())
}

#[tauri::command]
pub fn load_decompose_job(
    manifest_path: String,
) -> AppResult<crate::decompose::DecomposeJobResult> {
    crate::decompose::load_decompose_job_from_manifest(std::path::Path::new(&manifest_path))
}

#[tauri::command]
pub async fn defringe_decompose_layer(
    layer_image_path: String,
    choke_px: u32,
) -> AppResult<String> {
    tokio::task::spawn_blocking(move || {
        crate::decompose::apply_layer_defringe(&layer_image_path, choke_px)
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?
}

#[tauri::command]
pub async fn export_decompose_psd(
    app: tauri::AppHandle,
    manifest_path: String,
    layers: Vec<crate::decompose::DecomposeLayerInfo>,
    out_psd_path: Option<String>,
    reveal: bool,
) -> AppResult<String> {
    let psd_path = tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::decompose::save_and_rebuild_psd(state.inner(), &manifest_path, layers, out_psd_path)
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))??;
    if reveal {
        let _ = reveal_in_explorer(psd_path.clone());
    }
    Ok(psd_path)
}

#[tauri::command]
pub async fn export_decompose_bundle(
    manifest_path: String,
    dest_dir: String,
    layers: Vec<crate::decompose::DecomposeLayerInfo>,
    reveal: bool,
) -> AppResult<String> {
    let dir_out = tokio::task::spawn_blocking(move || {
        crate::decompose::export_decompose_parts_bundle(&manifest_path, &dest_dir, layers)
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))??;
    if reveal {
        let _ = reveal_in_explorer(dir_out.clone());
    }
    Ok(dir_out)
}

#[tauri::command]
pub async fn pick_export_dir(initial_dir: Option<String>) -> Option<String> {
    pick_decompose_dir(initial_dir).await
}

#[tauri::command]
pub fn perform_window_close(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    action: String,
) -> AppResult<()> {
    if let Some(win) = app.get_webview_window("main") {
        if action.trim().eq_ignore_ascii_case("tray") {
            let _ = state.persist_settings();
            let _ = win.hide();
        } else {
            crate::mcp::bridge::cleanup_bridge_file(&state.app_data_dir);
            app.exit(0);
        }
    } else {
        crate::mcp::bridge::cleanup_bridge_file(&state.app_data_dir);
        app.exit(0);
    }
    Ok(())
}

#[tauri::command]
pub fn get_agent_hub_status(
    state: State<'_, AppState>,
) -> AppResult<crate::mcp::installer::AgentHubStatus> {
    crate::mcp::installer::get_hub_status(&state.app_data_dir)
}

#[tauri::command]
pub fn install_agent_integration(
    state: State<'_, AppState>,
    agent_id: String,
) -> AppResult<crate::mcp::installer::AgentHubStatus> {
    crate::mcp::installer::install_for_agent(&state.app_data_dir, &agent_id)
}

#[tauri::command]
pub fn uninstall_agent_integration(
    state: State<'_, AppState>,
    agent_id: String,
) -> AppResult<crate::mcp::installer::AgentHubStatus> {
    crate::mcp::installer::uninstall_for_agent(&state.app_data_dir, &agent_id)
}

#[tauri::command]
pub fn export_agent_skill_bundle(
    state: State<'_, AppState>,
    reveal: bool,
) -> AppResult<String> {
    crate::mcp::installer::export_skill_bundle(&state.app_data_dir, reveal)
}

#[tauri::command]
pub fn list_pose_actions(
    state: State<'_, AppState>,
) -> AppResult<Vec<crate::pose3d::PoseActionClip>> {
    crate::pose3d::ensure_seeded_actions(&state.app_data_dir)
}

#[tauri::command]
pub fn save_pose_action(
    state: State<'_, AppState>,
    clip: crate::pose3d::PoseActionClip,
) -> AppResult<crate::pose3d::PoseActionClip> {
    crate::pose3d::save_pose_action_clip(&state.app_data_dir, clip)
}

#[tauri::command]
pub fn delete_pose_action(state: State<'_, AppState>, id: String) -> AppResult<bool> {
    crate::pose3d::delete_pose_action_clip(&state.app_data_dir, &id)
}

#[tauri::command]
pub fn render_pose_action_grid(
    state: State<'_, AppState>,
    action_id: String,
    rows: u32,
    cols: u32,
    width: Option<u32>,
    height: Option<u32>,
) -> AppResult<String> {
    let clip = crate::pose3d::get_pose_action(&state.app_data_dir, &action_id)?;
    let w = width.unwrap_or(1536).clamp(256, 4096);
    let h = height.unwrap_or(1024).clamp(256, 4096);
    let png_bytes = crate::pose3d::render_pose_clip_grid_png(&clip, rows, cols, w, h)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    Ok(format!("data:image/png;base64,{}", b64))
}

#[tauri::command]
pub fn poll_mcp_pose_request(
    state: State<'_, AppState>,
) -> AppResult<Option<crate::pose3d::McpPoseBridgeRequest>> {
    crate::pose3d::poll_bridge_request(&state.app_data_dir)
}

#[tauri::command]
pub fn complete_mcp_pose_request(
    state: State<'_, AppState>,
    req_id: String,
    data_url: String,
) -> AppResult<bool> {
    crate::pose3d::complete_bridge_request(&state.app_data_dir, &req_id, &data_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload(sketch_path: Option<&str>, sketch_data_url: Option<&str>) -> GeneratePayload {
        GeneratePayload {
            profile_id: "default".to_string(),
            model: "gpt-image-1".to_string(),
            prompt: "silver knight running".to_string(),
            archetype: "character_card".to_string(),
            archetype_prompt: "Full-Body Game Character".to_string(),
            style_prompt: "hand-painted fantasy".to_string(),
            project_style_prompt: "".to_string(),
            background_prompt: "Pure flat #FFFFFF white backdrop, zero vignette.".to_string(),
            negative_prompt: "no text".to_string(),
            size: "1536x1024".to_string(),
            project: "test".to_string(),
            count: 1,
            sketch_data_url: sketch_data_url.map(|s| s.to_string()),
            sketch_path: sketch_path.map(|s| s.to_string()),
            pixel_grid_size: None,
            pixel_grid_style: None,
            pixel_auto_snap: None,
            pixel_auto_cutout: None,
            pixel_palette_colors: None,
        }
    }

    #[test]
    fn test_resolve_sketch_input_missing_path_returns_not_found() {
        let missing = std::env::temp_dir().join(format!(
            "sketch2asset_missing_{}.png",
            uuid::Uuid::new_v4().simple()
        ));
        let payload = sample_payload(Some(&missing.to_string_lossy()), None);
        let err = resolve_sketch_input(&payload)
            .expect_err("non-existent sketch_path must fail with NotFound instead of falling back");
        assert_eq!(err.code, AppErrorCode::NotFound);
        assert!(err.message.contains("not found"), "msg={}", err.message);
    }

    #[test]
    fn test_resolve_sketch_input_unreadable_directory_returns_not_found() {
        let dir = std::env::temp_dir();
        let payload = sample_payload(Some(&dir.to_string_lossy()), None);
        let err = resolve_sketch_input(&payload)
            .expect_err("directory path cannot be read as image file");
        assert_eq!(err.code, AppErrorCode::NotFound);
    }

    #[test]
    fn test_resolve_sketch_input_existing_file_loads_bytes_and_mime() {
        let tmp_file = std::env::temp_dir().join(format!(
            "sketch2asset_ref_{}.jpg",
            uuid::Uuid::new_v4().simple()
        ));
        let expected = b"fake-jpeg-data";
        fs::write(&tmp_file, expected).unwrap();

        let payload = sample_payload(Some(&format!("  {}  ", tmp_file.display())), None);
        let res = resolve_sketch_input(&payload).unwrap();
        let _ = fs::remove_file(&tmp_file);

        let (bytes, mime) = res.expect("expected resolved sketch bytes");
        assert_eq!(bytes, expected);
        assert_eq!(mime, "image/jpeg");
    }

    #[test]
    fn test_resolve_sketch_input_blank_or_none_returns_ok_none() {
        let payload_none = sample_payload(None, None);
        assert!(resolve_sketch_input(&payload_none).unwrap().is_none());

        let payload_blank = sample_payload(Some("   "), Some("  "));
        assert!(resolve_sketch_input(&payload_blank).unwrap().is_none());
    }

    #[test]
    fn test_resolve_sketch_input_invalid_data_url_returns_invalid_input() {
        let payload = sample_payload(None, Some("not-a-valid-data-url"));
        let err = resolve_sketch_input(&payload).expect_err("malformed data URL must fail");
        assert_eq!(err.code, AppErrorCode::InvalidInput);
    }

    #[test]
    fn test_assemble_game_asset_prompt_prefixes_background_and_sketch() {
        let payload = sample_payload(None, None);
        let prompt = assemble_game_asset_prompt(&payload, true);
        assert!(prompt.contains("Based on the provided reference/sketch"));
        assert!(prompt.contains("CRITICAL BACKGROUND RULE: Pure flat #FFFFFF white backdrop"));
        assert!(prompt.contains("Target Canvas Aspect Ratio & Resolution: 3:2 horizontal landscape (1536x1024px)."));
        assert!(prompt.contains("STRICT AVOID / NEGATIVE CONSTRAINTS: no text"));
    }

    #[test]
    fn test_parse_semver_tuple_and_is_semver_newer() {
        assert_eq!(parse_semver_tuple("v0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_semver_tuple("V0.2"), Some((0, 2, 0)));
        assert_eq!(parse_semver_tuple("1.2.3-beta.1+build"), Some((1, 2, 3)));
        assert_eq!(parse_semver_tuple("2"), Some((2, 0, 0)));
        assert_eq!(parse_semver_tuple(""), None);
        assert_eq!(parse_semver_tuple("v"), None);
        assert_eq!(parse_semver_tuple("v0.2.x"), None);

        assert!(!is_semver_newer("v0.2.0", "0.2.1"));
        assert!(!is_semver_newer("v0.2.1", "0.2.1"));
        assert!(is_semver_newer("v0.2.2", "0.2.1"));
        assert!(is_semver_newer("v0.3.0", "0.2.1"));
        assert!(is_semver_newer("v1.0.0", "0.2.1"));
        assert!(!is_semver_newer("", "0.2.1"));
        assert!(!is_semver_newer("invalid", "0.2.1"));
        assert!(is_semver_newer("V0.3", "0.2.1"));
    }

    #[test]
    fn test_pick_release_patch_asset_and_url_validation() {
        let with_patch = vec![
            serde_json::json!({
                "name": "Sketch2Asset_v0.2.2_x64_Setup.exe",
                "browser_download_url": "https://github.com/kbkkb/Sketch2Asset/releases/download/v0.2.2/Sketch2Asset_v0.2.2_x64_Setup.exe",
                "size": 25000000
            }),
            serde_json::json!({
                "name": "Sketch2Asset_v0.2.2_Portable_x64.zip",
                "browser_download_url": "https://github.com/kbkkb/Sketch2Asset/releases/download/v0.2.2/Sketch2Asset_v0.2.2_Portable_x64.zip",
                "size": 28000000
            }),
            serde_json::json!({
                "name": "Sketch2Asset_v0.2.2_Patch_x64.zip",
                "browser_download_url": "https://github.com/kbkkb/Sketch2Asset/releases/download/v0.2.2/Sketch2Asset_v0.2.2_Patch_x64.zip",
                "size": 11000000
            }),
        ];
        let (url, name, size) = pick_release_patch_asset(&with_patch);
        assert_eq!(name.as_deref(), Some("Sketch2Asset_v0.2.2_Patch_x64.zip"));
        assert_eq!(size, Some(11000000));
        assert!(validate_release_download_url(url.as_deref().unwrap()).is_ok());

        let fallback_portable = vec![with_patch[0].clone(), with_patch[1].clone()];
        let (_, fb_name, fb_size) = pick_release_patch_asset(&fallback_portable);
        assert_eq!(fb_name.as_deref(), Some("Sketch2Asset_v0.2.2_Portable_x64.zip"));
        assert_eq!(fb_size, Some(28000000));

        assert!(validate_release_download_url("https://evil.example.com/patch.zip").is_err());
        assert!(validate_release_download_url("https://github.com/kbkkb/Sketch2Asset/releases/download/v0.2.2/setup.exe").is_err());
    }

    #[test]
    fn test_config_bundle_export_import_roundtrip_idempotent_and_v1_bom() {
        let base_a = std::env::temp_dir().join(format!("s2a_cfg_a_{}", uuid::Uuid::new_v4()));
        let base_b = std::env::temp_dir().join(format!("s2a_cfg_b_{}", uuid::Uuid::new_v4()));
        let state_a = AppState::initialize(base_a.join("appdata"), base_a.join("ws")).unwrap();

        // Populate custom profile (>8 models!), API key, preferences, and SQLite project in state_a
        let prof_id = "prof_test_1".to_string();
        state_a.secrets.set_key(&prof_id, "sk-test-secret-999");
        let ten_models: Vec<String> = (1..=10).map(|i| format!("model-{}", i)).collect();
        {
            let mut g = state_a.settings.lock().unwrap();
            g.theme = "light".to_string();
            g.language = "en".to_string();
            g.default_style = "pixel".to_string();
            g.close_behavior = "tray".to_string();
            g.active_project = "PixelQuest".to_string();
            g.active_profile_id = prof_id.clone();
            g.profiles = vec![ProviderProfile {
                id: prof_id.clone(),
                name: "Gemini Hub".to_string(),
                api_base: "https://generativelanguage.googleapis.com/v1beta".to_string(),
                api_mode: "chat".to_string(),
                api_model: "model-3".to_string(),
                models: ten_models.clone(),
                fetched_models: ten_models.clone(),
                has_key: true,
                comfy_config: None,
            }];
        }
        state_a.persist_settings().unwrap();
        state_a
            .db
            .upsert_project("PixelQuest", "pixel", "16-bit crisp RPG", &[])
            .unwrap();

        let exported = build_config_bundle_json(&state_a).unwrap();
        assert!(exported.contains("\"sk-test-secret-999\""));
        assert!(exported.contains("\"PixelQuest\""));

        // Import into a brand-new clean state_b (with UTF-8 BOM prefix to verify Notepad safety)
        let state_b = AppState::initialize(base_b.join("appdata"), base_b.join("ws")).unwrap();
        let with_bom = format!("\u{feff}{}", exported);
        let imported_once = apply_config_bundle_json(&state_b, &with_bom).unwrap();
        assert_eq!(
            imported_once.profiles.len(),
            1,
            "Factory empty prof_default should be replaced by real imported profile"
        );
        assert_eq!(imported_once.active_profile_id, prof_id);
        assert_eq!(imported_once.theme, "light");
        assert_eq!(imported_once.language, "en");
        assert_eq!(imported_once.default_style, "pixel");
        assert_eq!(imported_once.close_behavior, "tray");
        assert_eq!(
            imported_once.profiles[0].models.len(),
            10,
            "All 10 enabled models must be preserved without >8 truncation"
        );
        assert_eq!(
            state_b.secrets.get_key(&prof_id).as_deref(),
            Some("sk-test-secret-999")
        );
        let projs = state_b.db.list_projects().unwrap();
        assert!(projs.iter().any(|p| p.name == "PixelQuest" && p.style == "pixel"));

        // Re-importing the exact same bundle MUST be idempotent (no duplicate profiles!)
        let imported_twice = apply_config_bundle_json(&state_b, &exported).unwrap();
        assert_eq!(imported_twice.profiles.len(), 1);

        // Also verify legacy v1 config.json compatibility
        let v1_json = r#"{
            "profiles": [
                {
                    "name": "Legacy OpenAI",
                    "apiBase": "https://api.openai.com/v1",
                    "apiKey": "sk-legacy-123",
                    "apiMode": "images",
                    "apiModel": "gpt-image-1",
                    "models": ["gpt-image-1", "dall-e-3"]
                }
            ]
        }"#;
        let after_v1 = apply_config_bundle_json(&state_b, v1_json).unwrap();
        assert_eq!(after_v1.profiles.len(), 2);

        let _ = fs::remove_dir_all(&base_a);
        let _ = fs::remove_dir_all(&base_b);
    }
}
