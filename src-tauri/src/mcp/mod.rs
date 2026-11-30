pub mod bridge;
pub mod installer;

use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use tauri::{Emitter, Manager};

use crate::commands::{
    assemble_game_asset_prompt, fit_image_to_target_size, resolve_sketch_input,
    sanitize_project_name, save_generated_image, GeneratePayload,
};
use crate::error::{AppError, AppErrorCode, AppResult};
use crate::postprocess;
use crate::providers;
use crate::state::AppState;

pub fn init_standalone_state() -> AppResult<AppState> {
    let app_data_dir = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("com.sketch2asset.app");

    let mut workspace_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    if workspace_dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.eq_ignore_ascii_case("bin"))
        .unwrap_or(false)
    {
        if let Some(parent) = workspace_dir.parent() {
            workspace_dir = parent.to_path_buf();
        }
    }

    AppState::initialize(app_data_dir, workspace_dir)
}

fn default_archetype_prompt(arch: &str) -> &'static str {
    match arch {
        "item_icon" => "Game Item Icon: Single isolated object centered on canvas, clear readable silhouette, generous margin around edges, no cropped parts.",
        "pixel_sprite" => "Authentic Pixel Art Sprite: Strict 1:1 square pixel grid, flat solid colors per cell, zero sub-pixel anti-aliasing or mixels, clean 1px dark outline.",
        "character_card" => "Full-Body Game Character Concept: Complete head-to-toe standing figure, clear silhouette and costume layering.",
        "sprite_sheet" => "2D Game Character Animation Sprite Sheet: Strictly uniform row-by-column grid (such as 2x3 or 2x4), one full character per cell centered inside a 75% safe zone with generous padding, consistent character identity, proportions, weapon, and facing direction across all frames, no visible grid lines or text.",
        "tile_texture" => "Orthographic Seamless Game Tile Texture: 90-degree top-down flat diffuse lighting, repeatable surface pattern.",
        "ui_element" => "Game UI Component / Frame: Symmetrical front-facing orthographic UI element, clean center area.",
        _ => "High quality 2D game-ready digital asset, crisp edges and clean silhouette.",
    }
}

async fn exec_status(state: &AppState) -> AppResult<Value> {
    state.reload_settings_from_disk();
    let settings = state.settings.lock().unwrap().clone();
    let active_prof = settings
        .profiles
        .iter()
        .find(|p| p.id == settings.active_profile_id)
        .cloned();
    let has_key = active_prof
        .as_ref()
        .map(|p| state.secrets.has_key(&p.id) || p.api_mode == "comfyui")
        .unwrap_or(false);
    let all_profiles: Vec<Value> = settings
        .profiles
        .iter()
        .map(|p| {
            let hk = state.secrets.has_key(&p.id) || p.api_mode == "comfyui";
            json!({
                "id": p.id,
                "name": p.name,
                "apiBase": p.api_base,
                "apiMode": p.api_mode,
                "apiModel": p.api_model,
                "enabledModels": p.models,
                "hasApiKey": hk,
                "isActive": p.id == settings.active_profile_id
            })
        })
        .collect();
    let projects = state.db.list_projects().unwrap_or_default();
    let matting_models = state.matting.list_models();

    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "appDataDir": state.app_data_dir,
        "libraryRoot": state.library_root,
        "activeProject": settings.active_project,
        "activeProfileId": settings.active_profile_id,
        "activeProfile": active_prof.map(|p| json!({
            "id": p.id,
            "name": p.name,
            "apiBase": p.api_base,
            "apiMode": p.api_mode,
            "apiModel": p.api_model,
            "enabledModels": p.models,
            "hasApiKey": has_key
        })),
        "profiles": all_profiles,
        "projects": projects,
        "mattingModels": matting_models
    }))
}

async fn exec_create_project(state: &AppState, args: &Value) -> AppResult<Value> {
    state.reload_settings_from_disk();
    let raw_name = args
        .get("name")
        .or_else(|| args.get("project"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let clean = sanitize_project_name(raw_name);
    if clean.is_empty() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "Project 'name' is required and cannot be empty",
        ));
    }

    let style = args
        .get("style")
        .and_then(|v| v.as_str())
        .unwrap_or("default")
        .to_string();
    let style_prompt = args
        .get("style_prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let set_active = args
        .get("set_active")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let existing = state
        .db
        .list_projects()?
        .into_iter()
        .find(|p| p.name == clean);
    let refs = existing.map(|p| p.reference_images).unwrap_or_default();

    let dir = state.library_root.join(&clean);
    fs::create_dir_all(&dir)?;
    let meta = json!({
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

    if set_active {
        {
            let mut guard = state.settings.lock().unwrap();
            guard.active_project = clean.clone();
        }
        state.persist_settings()?;
    }

    let projects = state.db.list_projects()?;
    Ok(json!({
        "createdOrUpdatedProject": clean,
        "activeProject": state.settings.lock().unwrap().active_project,
        "projects": projects
    }))
}

async fn exec_switch_profile(state: &AppState, args: &Value) -> AppResult<Value> {
    state.reload_settings_from_disk();
    let target_profile = args
        .get("profile_id")
        .or_else(|| args.get("profile"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let target_model = args
        .get("model")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let target_project = args
        .get("active_project")
        .or_else(|| args.get("project"))
        .and_then(|v| v.as_str())
        .map(|s| sanitize_project_name(s));

    {
        let mut guard = state.settings.lock().unwrap();

        if let Some(ref prof_query) = target_profile {
            let q_lower = prof_query.to_lowercase();
            let found_id = guard
                .profiles
                .iter()
                .find(|p| {
                    p.id.eq_ignore_ascii_case(prof_query)
                        || p.name.eq_ignore_ascii_case(prof_query)
                        || p.name.to_lowercase().contains(&q_lower)
                })
                .map(|p| p.id.clone())
                .ok_or_else(|| {
                    AppError::new(
                        AppErrorCode::NotFound,
                        format!("No provider profile matching '{}'", prof_query),
                    )
                })?;
            guard.active_profile_id = found_id;
        }

        if let Some(ref m) = target_model {
            let active_id = guard.active_profile_id.clone();
            if let Some(prof) = guard.profiles.iter_mut().find(|p| p.id == active_id) {
                prof.api_model = m.clone();
                if !prof.models.contains(m) {
                    prof.models.push(m.clone());
                }
            }
        }

        if let Some(proj) = target_project {
            guard.active_project = proj;
        }
    }

    state.persist_settings()?;
    exec_status(state).await
}

async fn exec_generate_asset(state: &AppState, args: &Value) -> AppResult<Value> {
    state.reload_settings_from_disk();
    let prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if prompt.is_empty() {
        return Err(AppError::new(AppErrorCode::InvalidInput, "prompt is required"));
    }

    let settings = state.settings.lock().unwrap().clone();
    let profile_query = args
        .get("profile_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&settings.active_profile_id);

    let prof = settings
        .profiles
        .iter()
        .find(|p| {
            p.id.eq_ignore_ascii_case(profile_query)
                || p.name.eq_ignore_ascii_case(profile_query)
                || p.name
                    .to_lowercase()
                    .contains(&profile_query.to_lowercase())
        })
        .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "Active provider profile not found"))?
        .clone();
    let profile_id = prof.id.clone();

    let model = args
        .get("model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if !prof.api_model.trim().is_empty() {
                prof.api_model.clone()
            } else {
                prof.models.first().cloned().unwrap_or_default()
            }
        });

    let opt_key = state.secrets.get_key(&profile_id);
    if prof.api_mode != "comfyui" && opt_key.is_none() {
        return Err(AppError::new(
            AppErrorCode::MissingApiKey,
            "API Key not configured in Sketch2Asset. Please set it in Sketch2Asset Settings first.",
        ));
    }
    let api_key = opt_key.unwrap_or_default();

    let archetype = args
        .get("archetype")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("item_icon")
        .to_string();

    let size = args
        .get("size")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("1024x1024")
        .to_string();

    let project = args
        .get("project")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&settings.active_project)
        .to_string();

    let style_prompt = args
        .get("style_prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let negative_prompt = args
        .get("negative_prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("no text, no watermark, no cropped edges, no cast ground shadow, no backdrop vignette, no gradient background")
        .to_string();

    let sketch_path = args
        .get("sketch_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    let align_spritesheet = args
        .get("align_spritesheet")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let sprite_rows = args
        .get("sprite_rows")
        .or_else(|| args.get("rows"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let sprite_cols = args
        .get("sprite_cols")
        .or_else(|| args.get("cols"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let export_frames = args
        .get("export_frames")
        .and_then(|v| v.as_bool())
        .unwrap_or(align_spritesheet);

    let project_style_prompt = state
        .db
        .list_projects()
        .ok()
        .and_then(|list| list.into_iter().find(|p| p.name == project))
        .map(|p| p.style_prompt)
        .unwrap_or_default();

    let is_pixel_art = args
        .get("pixel_perfect")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| {
            postprocess::is_pixel_art_requested(
                &archetype,
                &prompt,
                &format!("{} {}", style_prompt, project_style_prompt),
            )
        });
    let pixel_block_size = args
        .get("pixel_block_size")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);

    // Default auto_remove_bg to true for sprite sheets and pixel sprites unless explicitly passed as false
    let auto_remove_bg = args
        .get("auto_remove_bg")
        .and_then(|v| v.as_bool())
        .unwrap_or(align_spritesheet || is_pixel_art || archetype == "pixel_sprite");

    let output_path = args
        .get("output_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);

    let background_prompt = resolve_mcp_background_prompt(&archetype, auto_remove_bg);

    let payload = GeneratePayload {
        profile_id,
        model: model.clone(),
        prompt: prompt.clone(),
        archetype: archetype.clone(),
        archetype_prompt: default_archetype_prompt(&archetype).to_string(),
        style_prompt,
        project_style_prompt,
        background_prompt: background_prompt.to_string(),
        negative_prompt,
        size: size.clone(),
        project: project.clone(),
        count: 1,
        sketch_data_url: None,
        sketch_path,
        pixel_grid_size: None,
        pixel_grid_style: None,
        pixel_auto_snap: None,
        pixel_auto_cutout: None,
        pixel_palette_colors: None,
    };

    let sketch_bytes = resolve_sketch_input(&payload)?;
    let secondary_ref_bytes = if let Some(sec_path_str) = args
        .get("secondary_ref_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(sec_path_str);
        if !p.exists() || !p.is_file() {
            return Err(AppError::new(
                AppErrorCode::NotFound,
                format!("Secondary reference image not found: {}", sec_path_str),
            ));
        }
        let b = fs::read(&p)?;
        Some((b, "image/png".to_string()))
    } else {
        None
    };

    let requested_grid_guide = args
        .get("pixel_grid_guide")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);
    let can_use_grid_guide = align_spritesheet || secondary_ref_bytes.is_none();
    let active_grid_guide = if !can_use_grid_guide {
        None
    } else {
        match requested_grid_guide {
            Some(0) => None,
            Some(n) => Some(n.clamp(8, 256)),
            None if archetype == "pixel_sprite" => Some(64),
            None if align_spritesheet && is_pixel_art => Some(96),
            None => None,
        }
    };
    let grid_guide_style = if args.get("pixel_grid_style").and_then(|v| v.as_str()).is_some() {
        postprocess::PixelGridStyle::from_str_opt(
            args.get("pixel_grid_style").and_then(|v| v.as_str()),
        )
    } else if auto_remove_bg {
        postprocess::PixelGridStyle::Chroma
    } else {
        postprocess::PixelGridStyle::Neutral
    };

    let has_any_ref = sketch_bytes.is_some() || secondary_ref_bytes.is_some();
    let final_prompt = assemble_game_asset_prompt(&payload, has_any_ref);

    let mut used_grid_canvas: Option<(u32, postprocess::PixelGridStyle)> = None;
    let (mut img_bytes, via) = if let Some(grid_cells) = active_grid_guide {
        let (tw, th) = providers::parse_size_dims(&size).unwrap_or((1024, 1024));
        let (sheet_r_opt, sheet_c_opt) = if align_spritesheet {
            let (ir, ic) = postprocess::infer_sprite_grid(&prompt, sprite_rows, sprite_cols);
            (Some(ir), Some(ic))
        } else {
            (None, None)
        };
        let pose_overlay_img = if align_spritesheet {
            secondary_ref_bytes
                .as_ref()
                .and_then(|(b, _)| image::load_from_memory(b).ok())
        } else {
            None
        };
        let (guide_png, cols, rows) = postprocess::render_spritesheet_checkerboard_guide_png(
            tw,
            th,
            grid_cells,
            grid_guide_style,
            sheet_r_opt,
            sheet_c_opt,
            pose_overlay_img.as_ref(),
        )
        .map_err(|e| AppError::new(AppErrorCode::Internal, e))?;
        let guided_prompt = if align_spritesheet && pose_overlay_img.is_some() {
            let header = postprocess::build_checkerboard_guide_prompt_rules_with_layout(
                cols,
                rows,
                grid_guide_style,
                postprocess::PixelGuideLayout::SpriteSheet {
                    frame_rows: sheet_r_opt,
                    frame_cols: sheet_c_opt,
                },
                sketch_bytes.is_some(),
                true,
            );
            let mut stripped = payload.clone();
            stripped.background_prompt.clear();
            format!(
                "{}\n\n{}",
                header,
                crate::commands::assemble_game_asset_prompt(&stripped, sketch_bytes.is_some())
            )
        } else {
            crate::commands::assemble_guided_pixel_prompt(
                &payload,
                sketch_bytes.is_some(),
                cols,
                rows,
                grid_guide_style,
            )
        };
        let (b, ep) = providers::generate_with_grid_guide(
            &state.http,
            &prof.api_mode,
            &prof.api_base,
            &api_key,
            &model,
            &guided_prompt,
            &final_prompt,
            &payload.negative_prompt,
            &size,
            sketch_bytes.clone(),
            guide_png,
            prof.comfy_config.as_ref(),
        )
        .await?;
        if !ep.contains("grid-fallback") {
            used_grid_canvas = Some((grid_cells, grid_guide_style));
        }
        (b, ep)
    } else if prof.api_mode == "comfyui" {
        providers::comfyui::generate_via_comfyui(
            &state.http,
            &prof.api_base,
            if api_key.is_empty() { None } else { Some(&api_key) },
            &model,
            &final_prompt,
            &payload.negative_prompt,
            &size,
            sketch_bytes.or_else(|| secondary_ref_bytes.clone()),
            secondary_ref_bytes,
            prof.comfy_config.as_ref(),
        )
        .await?
    } else if let (Some(primary), Some(secondary)) = (sketch_bytes.clone(), secondary_ref_bytes.clone()) {
        if prof.api_mode == "chat" {
            providers::edit_regions_via_chat(
                &state.http,
                &prof.api_base,
                &api_key,
                &model,
                &final_prompt,
                primary,
                Some(secondary),
            )
            .await?
        } else {
            providers::edit_regions_via_images(
                &state.http,
                &prof.api_base,
                &api_key,
                &model,
                &final_prompt,
                &size,
                primary,
                Some(secondary),
                None,
            )
            .await?
        }
    } else if prof.api_mode == "chat" {
        providers::generate_via_chat(
            &state.http,
            &prof.api_base,
            &api_key,
            &model,
            &final_prompt,
            sketch_bytes.or(secondary_ref_bytes),
        )
        .await?
    } else {
        providers::generate_via_images(
            &state.http,
            &prof.api_base,
            &api_key,
            &model,
            &final_prompt,
            &size,
            sketch_bytes.or(secondary_ref_bytes),
        )
        .await?
    };

    let mut matting_provider = None;
    let mut sprite_grid_meta = None;
    let mut aligned_frames_out: Vec<image::RgbaImage> = Vec::new();
    let mut native_1x_out: Option<image::RgbaImage> = None;
    let mut detected_block_size: Option<u32> = None;
    let mut skip_resize_on_save = false;

    if let Ok(mut dyn_img) = image::load_from_memory(&img_bytes) {
        if let Some((tw, th)) = providers::parse_size_dims(&size) {
            if dyn_img.width() != tw || dyn_img.height() != th {
                dyn_img = fit_image_to_target_size(dyn_img, tw, th);
            }
        }

        if let Some((grid_cells, g_style)) = used_grid_canvas {
            let is_tile = archetype == "tile_texture";
            let requested_palette_colors = args
                .get("pixel_palette_colors")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let (mut q_img, n_img, scols, _srows) = postprocess::snap_guided_pixel_art(
                &dyn_img.to_rgba8(),
                grid_cells,
                g_style,
                auto_remove_bg,
                is_tile,
                requested_palette_colors,
            );
            let blk = (q_img.width() / scols.max(1)).max(1);
            if align_spritesheet {
                let (rows, cols) =
                    postprocess::infer_sprite_grid(&prompt, sprite_rows, sprite_cols);
                let preserve_vertical_arc = args
                    .get("preserve_vertical_arc")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let (aligned_sheet, aligned_frames) =
                    postprocess::align_spritesheet_uniform_grid_with_options(
                        &q_img,
                        rows,
                        cols,
                        0.86,
                        preserve_vertical_arc,
                    );
                q_img = aligned_sheet;
                aligned_frames_out = aligned_frames;
                let fw = aligned_frames_out
                    .first()
                    .map(|f| f.width())
                    .unwrap_or(q_img.width() / cols.max(1));
                let fh = aligned_frames_out
                    .first()
                    .map(|f| f.height())
                    .unwrap_or(q_img.height() / rows.max(1));
                sprite_grid_meta = Some(json!({
                    "rows": rows,
                    "cols": cols,
                    "frameCount": rows * cols,
                    "frameWidth": fw,
                    "frameHeight": fh,
                    "baselineRatio": 0.86,
                    "preserveVerticalArc": preserve_vertical_arc
                }));
            }
            let mut cursor = io::Cursor::new(Vec::new());
            if image::DynamicImage::ImageRgba8(q_img)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .is_ok()
            {
                img_bytes = cursor.into_inner();
            }
            if auto_remove_bg {
                matting_provider = Some("checkerboard_grid_cutout".to_string());
            }
            detected_block_size = Some(blk);
            native_1x_out = Some(n_img);
            skip_resize_on_save = true;
        } else {
            let sprite_grid = if align_spritesheet {
                Some(postprocess::infer_sprite_grid(
                    &prompt,
                    sprite_rows,
                    sprite_cols,
                ))
            } else {
                None
            };

            let mut rgba_img = if auto_remove_bg {
                let matting_res = match sprite_grid {
                    Some((rows, cols)) if rows.saturating_mul(cols) > 1 => {
                        state.matting.run_matting_spritesheet_grid(
                            &dyn_img, rows, cols, "birefnet", "auto", true, 1,
                        )
                    }
                    _ => state
                        .matting
                        .run_matting(&dyn_img, "birefnet", "auto", true, 1),
                };
                match matting_res {
                    Ok((rgba, prov)) => {
                        matting_provider = Some(prov);
                        rgba
                    }
                    Err(err) => {
                        eprintln!("[mcp] matting skipped due to error: {}", err);
                        dyn_img.to_rgba8()
                    }
                }
            } else {
                dyn_img.to_rgba8()
            };

            if let Some((rows, cols)) = sprite_grid {
                let preserve_vertical_arc = args
                    .get("preserve_vertical_arc")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let (aligned_sheet, aligned_frames) =
                    postprocess::align_spritesheet_uniform_grid_with_options(
                        &rgba_img,
                        rows,
                        cols,
                        0.86,
                        preserve_vertical_arc,
                    );

                if is_pixel_art {
                    let (q_sheet, n_sheet, q_frames, blk) = postprocess::quantize_spritesheet_frames(
                        &aligned_sheet,
                        &aligned_frames,
                        rows,
                        cols,
                        pixel_block_size,
                    );
                    rgba_img = q_sheet;
                    aligned_frames_out = q_frames;
                    native_1x_out = Some(n_sheet);
                    detected_block_size = Some(blk);
                } else {
                    rgba_img = aligned_sheet;
                    aligned_frames_out = aligned_frames;
                }

                let fw = aligned_frames_out
                    .first()
                    .map(|f| f.width())
                    .unwrap_or(rgba_img.width() / cols.max(1));
                let fh = aligned_frames_out
                    .first()
                    .map(|f| f.height())
                    .unwrap_or(rgba_img.height() / rows.max(1));

                sprite_grid_meta = Some(json!({
                    "rows": rows,
                    "cols": cols,
                    "frameCount": rows * cols,
                    "frameWidth": fw,
                    "frameHeight": fh,
                    "baselineRatio": 0.86,
                    "preserveVerticalArc": preserve_vertical_arc
                }));
                skip_resize_on_save = true;
            } else if is_pixel_art {
                let (q_img, n_img, blk) =
                    postprocess::quantize_pixel_art_grid(&rgba_img, pixel_block_size, true);
                rgba_img = q_img;
                native_1x_out = Some(n_img);
                detected_block_size = Some(blk);
                skip_resize_on_save = true;
            }

            let mut cursor = io::Cursor::new(Vec::new());
            if image::DynamicImage::ImageRgba8(rgba_img)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .is_ok()
            {
                img_bytes = cursor.into_inner();
            }
        }
    }

    let asset = save_generated_image(
        state,
        &img_bytes,
        &project,
        &archetype,
        &prompt,
        &model,
        &via,
        if skip_resize_on_save {
            None
        } else {
            Some(&size)
        },
    )?;

    let base_target_path = output_path
        .clone()
        .unwrap_or_else(|| PathBuf::from(&asset.file_path));
    let base_stem = base_target_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset")
        .to_string();
    let base_parent = base_target_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| state.library_root.clone());

    let mut exported_to = None;
    if let Some(out) = output_path {
        if let Some(parent) = out.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::copy(&asset.file_path, &out)?;
        exported_to = Some(out.to_string_lossy().replace('\\', "/"));
    }

    let mut native_1x_path = None;
    if let Some(n_img) = native_1x_out {
        let p1x = base_parent.join(format!("{}_native_1x.png", base_stem));
        if n_img.save_with_format(&p1x, image::ImageFormat::Png).is_ok() {
            native_1x_path = Some(p1x.to_string_lossy().replace('\\', "/"));
        }
    }

    let mut exported_frames = Vec::new();
    if export_frames && !aligned_frames_out.is_empty() {
        let frames_dir = base_parent.join(format!("{}_frames", base_stem));
        if fs::create_dir_all(&frames_dir).is_ok() {
            for (idx, frame_img) in aligned_frames_out.iter().enumerate() {
                let fp = frames_dir.join(format!("frame_{:02}.png", idx + 1));
                if frame_img.save_with_format(&fp, image::ImageFormat::Png).is_ok() {
                    exported_frames.push(fp.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }

    Ok(json!({
        "asset": asset,
        "exportedTo": exported_to,
        "autoRemovedBackground": matting_provider.is_some(),
        "mattingProvider": matting_provider,
        "spriteGrid": sprite_grid_meta,
        "exportedFrames": if exported_frames.is_empty() { Value::Null } else { json!(exported_frames) },
        "pixelPerfect": is_pixel_art,
        "pixelBlockSize": detected_block_size,
        "native1xPath": native_1x_path
    }))
}

fn exec_remove_background_sync(
    state: &AppState,
    args: &Value,
    cancel_rx: Option<&tokio::sync::watch::Receiver<bool>>,
) -> AppResult<Value> {
    let input_path = args
        .get("input_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if input_path.is_empty() || !Path::new(input_path).exists() {
        return Err(AppError::new(
            AppErrorCode::NotFound,
            format!("Input image not found: {}", input_path),
        ));
    }

    let model_id = args
        .get("model_id")
        .and_then(|v| v.as_str())
        .unwrap_or("birefnet");
    let device = args.get("device").and_then(|v| v.as_str()).unwrap_or("auto");
    let enhanced = args.get("enhanced").and_then(|v| v.as_bool()).unwrap_or(true);
    let choke = args.get("choke").and_then(|v| v.as_u64()).unwrap_or(1) as u8;

    let raw_bytes = fs::read(input_path)?;
    let dyn_img = image::load_from_memory(&raw_bytes)
        .map_err(|e| AppError::new(AppErrorCode::ImageDecode, e.to_string()))?;

    let (rgba, provider_info) = state
        .matting
        .run_matting(&dyn_img, model_id, device, enhanced, choke)?;
    if cancel_rx.map(|rx| *rx.borrow()).unwrap_or(false) {
        return Err(AppError::new(
            AppErrorCode::Cancelled,
            "Matting task cancelled by user in Sketch2Asset UI",
        ));
    }
    let (width, height) = rgba.dimensions();

    let mut png_buf = io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut png_buf, image::ImageFormat::Png)
        .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;
    let out_bytes = png_buf.into_inner();

    let output_path = if let Some(out) = args
        .get("output_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        PathBuf::from(out)
    } else {
        let p = Path::new(input_path);
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("cutout");
        p.with_file_name(format!("{}_nobg.png", stem))
    };

    if cancel_rx.map(|rx| *rx.borrow()).unwrap_or(false) {
        return Err(AppError::new(
            AppErrorCode::Cancelled,
            "Matting task cancelled by user in Sketch2Asset UI",
        ));
    }
    if let Some(parent) = output_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&output_path, &out_bytes)?;

    Ok(json!({
        "inputPath": input_path,
        "outputPath": output_path.to_string_lossy().replace('\\', "/"),
        "width": width,
        "height": height,
        "providerInfo": provider_info
    }))
}

async fn exec_remove_background(state: &AppState, args: &Value) -> AppResult<Value> {
    exec_remove_background_sync(state, args, None)
}

fn resolve_mcp_background_prompt(archetype: &str, auto_remove_bg: bool) -> &'static str {
    if archetype == "tile_texture" && !auto_remove_bg {
        "CRITICAL BACKGROUND RULE: Full-bleed seamless edge-to-edge orthographic surface texture filling the entire canvas with uniform flat lighting, no white borders or frames."
    } else {
        "CRITICAL BACKGROUND RULE: Pure flat solid studio white background (#FFFFFF) only, completely uniform with zero vignette, zero radial or studio gradients, zero floor plane, zero ground cast shadow, and no environment clutter."
    }
}

fn build_character_generate_args(args: &Value) -> AppResult<Value> {
    let sub_mode = args
        .get("sub_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("spritesheet");
    let user_prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if user_prompt.is_empty() {
        return Err(AppError::new(AppErrorCode::InvalidInput, "prompt is required"));
    }

    let explicit_rows = args.get("rows").and_then(|v| v.as_u64()).map(|v| v as u32);
    let explicit_cols = args.get("cols").and_then(|v| v.as_u64()).map(|v| v as u32);

    let mut merged = serde_json::Map::new();
    let initial_preserve_arc = args
        .get("preserve_vertical_arc")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if sub_mode == "spritesheet" {
        let (rows, cols) = postprocess::infer_sprite_grid(user_prompt, explicit_rows, explicit_cols);
        let choreo_prompt = postprocess::build_keyframe_choreography_prompt(user_prompt, rows, cols);
        merged.insert("prompt".to_string(), Value::String(choreo_prompt));
        merged.insert("align_spritesheet".to_string(), Value::Bool(true));
        merged.insert("preserve_vertical_arc".to_string(), Value::Bool(initial_preserve_arc));
        merged.insert("sprite_rows".to_string(), Value::Number(rows.into()));
        merged.insert("sprite_cols".to_string(), Value::Number(cols.into()));
    } else {
        let mode_prefix: String = match sub_mode {
            "turnaround" => "3-View Character Turnaround Sheet: Horizontally aligned Front view, Side view, and Back view of the exact same character standing on a single shared ground baseline, pure flat #FFFFFF white background (zero vignette, zero gradient, zero cast shadow).".to_string(),
            "outfit" => "Identity-Locked Character Outfit Skinning: Keep the character's facial features, hair, and body proportions strictly identical while changing costume/armor as requested, pure flat #FFFFFF white background (zero vignette, zero gradient, zero cast shadow).".to_string(),
            "expression" => {
                if explicit_rows == Some(1) && explicit_cols == Some(1) {
                    "Single Full Character Expression Variant: Strictly keep the exact same character identity, hairstyle, pose, body framing, camera crop, outfit, and pure flat #FFFFFF white background from the reference portrait while changing ONLY the facial expression and emotion as requested.".to_string()
                } else {
                    let r = explicit_rows.unwrap_or(2).max(1);
                    let c = explicit_cols.unwrap_or(2).max(1);
                    format!(
                        "{}x{} Character Expression Sheet Grid: {} distinct facial expressions of the exact same character in a clean {}x{} grid on a pure flat #FFFFFF white background (zero vignette, zero gradient, zero cast shadow).",
                        r, c, r * c, r, c
                    )
                }
            }
            _ => "2D Game Sprite Sheet Animation Sequence: Equally spaced sequential animation frames arranged in a clean horizontal/grid layout on a shared ground baseline, pure flat #FFFFFF white background (zero vignette, zero gradient, zero cast shadow).".to_string(),
        };
        merged.insert(
            "prompt".to_string(),
            Value::String(format!("{}\nSubject & Action: {}", mode_prefix, user_prompt)),
        );
    }

    let target_archetype = if sub_mode == "spritesheet" {
        "sprite_sheet"
    } else {
        "character_card"
    };
    merged.insert("archetype".to_string(), Value::String(target_archetype.to_string()));
    if let Some(anchor) = args
        .get("anchor_image_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        merged.insert("sketch_path".to_string(), Value::String(anchor.to_string()));
    }
    if let Some(sz) = args.get("size") {
        merged.insert("size".to_string(), sz.clone());
    } else {
        merged.insert("size".to_string(), Value::String("1536x1024".to_string()));
    }
    for passthrough_key in [
        "project",
        "profile_id",
        "model",
        "style_prompt",
        "negative_prompt",
        "auto_remove_bg",
        "pixel_perfect",
        "pixel_block_size",
        "export_frames",
        "output_path",
        "action_id",
        "camera_preset",
        "proportion",
        "weapon_type",
        "pose_reference_path",
        "preserve_vertical_arc",
    ] {
        if let Some(val) = args.get(passthrough_key) {
            merged.insert(passthrough_key.to_string(), val.clone());
        }
    }

    Ok(Value::Object(merged))
}

async fn exec_generate_character(state: &AppState, args: &Value) -> AppResult<Value> {
    let mut merged = build_character_generate_args(args)?;
    let sub_mode = args
        .get("sub_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("spritesheet");
    let user_prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();

    let mut used_pose_guide_path: Option<String> = None;
    let mut used_action_id: Option<String> = None;

    if sub_mode == "spritesheet" {
        let rows = merged
            .get("sprite_rows")
            .and_then(|v| v.as_u64())
            .unwrap_or(2) as u32;
        let cols = merged
            .get("sprite_cols")
            .and_then(|v| v.as_u64())
            .unwrap_or(3) as u32;
        let size_str = merged
            .get("size")
            .and_then(|v| v.as_str())
            .unwrap_or("1536x1024")
            .to_string();
        let (tw, th) = providers::parse_size_dims(&size_str).unwrap_or((1536, 1024));

        if let Some(pose_path) = args
            .get("pose_reference_path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let p = PathBuf::from(pose_path);
            if !p.exists() || !p.is_file() {
                return Err(AppError::new(
                    AppErrorCode::NotFound,
                    format!("pose_reference_path not found: {}", pose_path),
                ));
            }
            used_pose_guide_path = Some(pose_path.to_string());
        } else {
            let explicit_action = args
                .get("action_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let action_to_use = explicit_action.or_else(|| {
                crate::pose3d::infer_action_id_from_prompt(user_prompt).map(|s| s.to_string())
            });

            if let Some(act_id) = action_to_use {
                if let Ok(mut clip) = crate::pose3d::get_pose_action(&state.app_data_dir, &act_id) {
                    if let Some(cp) = args.get("camera_preset").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                        crate::pose3d::apply_camera_preset(&mut clip.camera, cp);
                    }
                    if let Some(pp) = args.get("proportion").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                        crate::pose3d::apply_proportion_preset(&mut clip.proportion, pp);
                    }
                    if let Some(wt) = args.get("weapon_type").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                        clip.proportion.weapon_type = wt.trim().to_string();
                    }
                    let app_data_clone = state.app_data_dir.clone();
                    let clip_render = clip.clone();
                    if let Ok(Ok((png_bytes, _via_renderer))) = tokio::task::spawn_blocking(move || {
                        crate::pose3d::render_pose_via_bridge_or_fallback(
                            &app_data_clone,
                            &clip_render,
                            rows,
                            cols,
                            tw,
                            th,
                        )
                    })
                    .await
                    {
                        let guide_dir = state.app_data_dir.join("pose3d_bridge");
                        let _ = fs::create_dir_all(&guide_dir);
                        let guide_file = guide_dir.join(format!("pose_guide_{}_{}x{}.png", clip.id, rows, cols));
                        if fs::write(&guide_file, &png_bytes).is_ok() {
                            used_pose_guide_path = Some(guide_file.to_string_lossy().replace('\\', "/"));
                            used_action_id = Some(clip.id.clone());
                        }
                    }
                }
            }
        }

        if let Some(ref guide_path) = used_pose_guide_path {
            if let Some(obj) = merged.as_object_mut() {
                obj.insert(
                    "secondary_ref_path".to_string(),
                    Value::String(guide_path.clone()),
                );
                let explicit_arc = args
                    .get("preserve_vertical_arc")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                obj.insert("preserve_vertical_arc".to_string(), Value::Bool(explicit_arc));
                if let Some(p_val) = obj.get("prompt").and_then(|v| v.as_str()).map(|s| s.to_string()) {
                    obj.insert(
                        "prompt".to_string(),
                        Value::String(format!(
                            "{}\n\n3D POSE SHEET STRUCTURAL GUIDE: Follow the provided {}x{} 3D stickman pose reference grid cell-by-cell (matching camera perspective, vertical root posture height, crouch depth, and left/right limb & weapon orientation) while painting the full detailed character in the requested art style (do NOT draw stickman geometry or dashed guide lines in the final output).",
                            p_val, rows, cols
                        )),
                    );
                }
            }
        }
    }

    let mut res = exec_generate_asset(state, &merged).await?;
    if let Some(obj) = res.as_object_mut() {
        if let Some(p) = used_pose_guide_path {
            obj.insert("poseGuidePath".to_string(), Value::String(p));
        }
        if let Some(a) = used_action_id {
            obj.insert("actionId".to_string(), Value::String(a));
        }
    }
    Ok(res)
}

async fn exec_list_actions(state: &AppState) -> AppResult<Value> {
    let clips = crate::pose3d::ensure_seeded_actions(&state.app_data_dir)?;
    let summary: Vec<Value> = clips
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "name": c.name,
                "nameEn": c.name_en,
                "category": c.category,
                "builtin": c.builtin,
                "loopAnim": c.loop_anim,
                "defaultRows": c.default_rows,
                "defaultCols": c.default_cols,
                "camera": c.camera,
                "proportion": c.proportion,
                "keyframeCount": c.keyframes.len()
            })
        })
        .collect();
    Ok(json!({
        "actions": summary,
        "cameraPresets": ["side_2d", "hd2d_45", "topdown_34", "topdown_pure"],
        "proportionPresets": ["chibi_2", "chibi_3", "standard_6"],
        "weaponTypes": ["none", "sword", "spear", "staff"]
    }))
}

async fn exec_edit_action(state: &AppState, args: &Value) -> AppResult<Value> {
    let action_id = args
        .get("action_id")
        .or_else(|| args.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if action_id.is_empty() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "action_id is required",
        ));
    }

    let mut clip = crate::pose3d::get_pose_action(&state.app_data_dir, action_id).unwrap_or_else(|_| {
        let mut base = crate::pose3d::builtin_pose_clips().into_iter().next().unwrap();
        base.id = action_id.to_string();
        base.name = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(action_id)
            .to_string();
        base.name_en = args
            .get("name_en")
            .and_then(|v| v.as_str())
            .unwrap_or(action_id)
            .to_string();
        base.builtin = false;
        base
    });

    if let Some(name) = args.get("name").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        clip.name = name.trim().to_string();
    }
    if let Some(name_en) = args.get("name_en").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        clip.name_en = name_en.trim().to_string();
    }
    if let Some(loop_anim) = args.get("loop_anim").and_then(|v| v.as_bool()) {
        clip.loop_anim = loop_anim;
    }
    if let Some(r) = args.get("default_rows").and_then(|v| v.as_u64()) {
        clip.default_rows = (r as u32).clamp(1, 8);
    }
    if let Some(c) = args.get("default_cols").and_then(|v| v.as_u64()) {
        clip.default_cols = (c as u32).clamp(1, 12);
    }
    if let Some(cp) = args.get("camera_preset").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        crate::pose3d::apply_camera_preset(&mut clip.camera, cp);
    }
    if let Some(yaw) = args.get("yaw").and_then(|v| v.as_f64()) {
        clip.camera.yaw = yaw as f32;
    }
    if let Some(pitch) = args.get("pitch").and_then(|v| v.as_f64()) {
        clip.camera.pitch = pitch as f32;
    }
    if let Some(ortho) = args.get("ortho").and_then(|v| v.as_bool()) {
        clip.camera.ortho = ortho;
    }
    if let Some(zoom) = args.get("zoom").and_then(|v| v.as_f64()) {
        clip.camera.zoom = (zoom as f32).clamp(0.4, 2.5);
    }
    if let Some(pp) = args.get("proportion").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        crate::pose3d::apply_proportion_preset(&mut clip.proportion, pp);
    }
    if let Some(hs) = args.get("head_scale").and_then(|v| v.as_f64()) {
        clip.proportion.head_scale = hs as f32;
    }
    if let Some(ts) = args.get("torso_scale").and_then(|v| v.as_f64()) {
        clip.proportion.torso_scale = ts as f32;
    }
    if let Some(ls) = args.get("limb_scale").and_then(|v| v.as_f64()) {
        clip.proportion.limb_scale = ls as f32;
    }
    if let Some(wt) = args.get("weapon_type").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        clip.proportion.weapon_type = wt.trim().to_string();
    }
    if let Some(ws) = args.get("weapon_scale").and_then(|v| v.as_f64()) {
        clip.proportion.weapon_scale = ws as f32;
    }
    if let Some(kfs_val) = args.get("keyframes") {
        if let Ok(kfs) = serde_json::from_value::<Vec<crate::pose3d::PoseKeyframe>>(kfs_val.clone()) {
            if !kfs.is_empty() {
                clip.keyframes = kfs;
            }
        }
    }

    let saved = crate::pose3d::save_pose_action_clip(&state.app_data_dir, clip)?;
    let req_id = crate::pose3d::push_live_action_to_bridge(
        &state.app_data_dir,
        &saved,
        saved.default_rows,
        saved.default_cols,
        1536,
        1024,
    );

    Ok(json!({
        "savedAction": saved,
        "bridgeRequestId": req_id
    }))
}

async fn exec_render_3d_pose(
    state: &AppState,
    args: &Value,
    app: Option<&tauri::AppHandle>,
) -> AppResult<Value> {
    let action_id = args
        .get("action_id")
        .and_then(|v| v.as_str())
        .unwrap_or("idle")
        .trim();
    let mut clip = crate::pose3d::get_pose_action(&state.app_data_dir, action_id)?;

    if let Some(cp) = args.get("camera_preset").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        crate::pose3d::apply_camera_preset(&mut clip.camera, cp);
    }
    if let Some(yaw) = args.get("yaw").and_then(|v| v.as_f64()) {
        clip.camera.yaw = yaw as f32;
    }
    if let Some(pitch) = args.get("pitch").and_then(|v| v.as_f64()) {
        clip.camera.pitch = pitch as f32;
    }
    if let Some(pp) = args.get("proportion").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        crate::pose3d::apply_proportion_preset(&mut clip.proportion, pp);
    }
    if let Some(wt) = args.get("weapon_type").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        clip.proportion.weapon_type = wt.trim().to_string();
    }

    let rows = args
        .get("rows")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or(clip.default_rows)
        .clamp(1, 8);
    let cols = args
        .get("cols")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or(clip.default_cols)
        .clamp(1, 12);
    let width = args
        .get("width")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or(1536)
        .clamp(256, 4096);
    let height = args
        .get("height")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or(1024)
        .clamp(256, 4096);

    let app_data_clone = state.app_data_dir.clone();
    let clip_render = clip.clone();
    let app_cloned = app.cloned();
    let (png_bytes, renderer_via) = tokio::task::spawn_blocking(move || {
        crate::pose3d::render_pose_via_bridge_or_fallback_with_notify(
            &app_data_clone,
            &clip_render,
            rows,
            cols,
            width,
            height,
            app_cloned.as_ref().map(|h| {
                let handle = h.clone();
                move |req_id: &str| {
                    emit_mcp_ui(
                        &handle,
                        json!({
                            "kind": "pose_render_requested",
                            "reqId": req_id,
                        }),
                    );
                }
            }),
        )
    })
    .await
    .map_err(|e| AppError::new(AppErrorCode::Internal, format!("Pose render task panicked: {}", e)))??;

    let out_path = if let Some(custom) = args
        .get("output_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        PathBuf::from(custom)
    } else {
        let dir = state.app_data_dir.join("pose3d_renders");
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("pose3d_{}_{}x{}.png", clip.id, rows, cols))
    };

    if let Some(parent) = out_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&out_path, &png_bytes)?;
    let clean_path = out_path.to_string_lossy().replace('\\', "/");

    Ok(json!({
        "actionId": clip.id,
        "rows": rows,
        "cols": cols,
        "width": width,
        "height": height,
        "camera": clip.camera,
        "proportion": clip.proportion,
        "rendererVia": renderer_via,
        "file_path": clean_path,
        "filePath": clean_path
    }))
}

async fn exec_list_assets(state: &AppState, args: &Value) -> AppResult<Value> {
    state.reload_settings_from_disk();
    let project = args.get("project").and_then(|v| v.as_str());
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
    let items = state.db.list_assets(project, limit)?;
    Ok(json!({ "assets": items }))
}

async fn exec_edit_region(state: &AppState, args: &Value) -> AppResult<Value> {
    state.reload_settings_from_disk();
    let input_path = args
        .get("input_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if input_path.is_empty() || !Path::new(input_path).exists() {
        return Err(AppError::new(
            AppErrorCode::NotFound,
            format!("Input image not found: {}", input_path),
        ));
    }
    let instruction = args
        .get("instruction")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if instruction.is_empty() {
        return Err(AppError::new(
            AppErrorCode::InvalidInput,
            "instruction is required",
        ));
    }
    let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0);
    let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0);
    let w = args.get("w").and_then(|v| v.as_i64()).unwrap_or(256);
    let h = args.get("h").and_then(|v| v.as_i64()).unwrap_or(256);

    let settings = state.settings.lock().unwrap().clone();
    let profile_query = args
        .get("profile_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&settings.active_profile_id);
    let prof = settings
        .profiles
        .iter()
        .find(|p| {
            p.id.eq_ignore_ascii_case(profile_query)
                || p.name.eq_ignore_ascii_case(profile_query)
                || p.name
                    .to_lowercase()
                    .contains(&profile_query.to_lowercase())
        })
        .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "Active provider profile not found"))?
        .clone();
    let model = args
        .get("model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if !prof.api_model.trim().is_empty() {
                prof.api_model.clone()
            } else {
                prof.models.first().cloned().unwrap_or_default()
            }
        });
    let opt_key = state.secrets.get_key(&prof.id);
    if prof.api_mode != "comfyui" && opt_key.is_none() {
        return Err(AppError::new(
            AppErrorCode::MissingApiKey,
            "API Key not configured",
        ));
    }
    let api_key = opt_key.unwrap_or_default();

    let orig_bytes = fs::read(input_path)?;
    let prompt = format!(
        "Precision Game Asset Region Edit Task:\nModify ONLY the rectangular region (x={}, y={}, width={}, height={}) according to this instruction: {}\nKeep all other areas, proportions, art style, lighting, and background strictly identical.",
        x, y, w, h, instruction
    );

    let (out_bytes, via) = if prof.api_mode == "comfyui" {
        providers::comfyui::generate_via_comfyui(
            &state.http,
            &prof.api_base,
            if api_key.is_empty() { None } else { Some(&api_key) },
            &model,
            &prompt,
            "",
            "1024x1024",
            Some((orig_bytes, "image/png".to_string())),
            None,
            prof.comfy_config.as_ref(),
        )
        .await?
    } else if prof.api_mode == "chat" {
        providers::edit_regions_via_chat(
            &state.http,
            &prof.api_base,
            &api_key,
            &model,
            &prompt,
            (orig_bytes, "image/png".to_string()),
            None,
        )
        .await?
    } else {
        providers::edit_regions_via_images(
            &state.http,
            &prof.api_base,
            &api_key,
            &model,
            &prompt,
            "1024x1024",
            (orig_bytes, "image/png".to_string()),
            None,
            None,
        )
        .await?
    };

    let output_path = if let Some(out) = args
        .get("output_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        PathBuf::from(out)
    } else {
        let p = Path::new(input_path);
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("edited");
        p.with_file_name(format!("{}_edited.png", stem))
    };

    if let Some(parent) = output_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&output_path, &out_bytes)?;

    Ok(json!({
        "inputPath": input_path,
        "outputPath": output_path.to_string_lossy().replace('\\', "/"),
        "via": via
    }))
}

async fn exec_decompose_status(state: &AppState) -> AppResult<Value> {
    state.reload_settings_from_disk();
    let status = crate::decompose::get_decompose_env_status(state);
    let mut out = serde_json::to_value(status).unwrap_or_else(|_| json!({}));
    if let Some(obj) = out.as_object_mut() {
        let active_val = if let Some(tr) = state.snapshot_decompose_tracker() {
            let now_ms = chrono::Utc::now().timestamp_millis();
            let end_ms = tr.finished_at_ms.unwrap_or(now_ms);
            let elapsed_sec =
                (((end_ms - tr.started_at_ms).max(0) as f64) / 100.0).round() / 10.0;
            let mut tv = serde_json::to_value(&tr).unwrap_or(Value::Null);
            if let Some(tobj) = tv.as_object_mut() {
                tobj.insert("elapsedSec".to_string(), json!(elapsed_sec));
            }
            tv
        } else {
            Value::Null
        };
        obj.insert("activeJob".to_string(), active_val);
    }
    Ok(out)
}

fn mcp_tools_schema() -> Value {
    json!({
        "tools": [
            {
                "name": "s2a_status",
                "description": "Get Sketch2Asset status, active project, active API provider, all configured profiles & models, projects, and installed local ONNX DirectML GPU matting models.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "s2a_create_project",
                "description": "Create or update a Sketch2Asset project folder (with optional style rules) and optionally set it as the active project.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Project name (e.g. '横板游戏MCP测试')" },
                        "style": { "type": "string", "description": "Optional preset style tag (default 'default')" },
                        "style_prompt": { "type": "string", "description": "Optional project-wide visual style rules injected into all generations" },
                        "set_active": { "type": "boolean", "description": "Whether to switch activeProject to this project immediately (default true)" }
                    },
                    "required": ["name"]
                }
            },
            {
                "name": "s2a_switch_profile",
                "description": "Switch the active provider profile, active model (apiModel), or active project (activeProject), and persist to settings.json immediately.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "profile_id": { "type": "string", "description": "Optional provider profile ID or name to activate" },
                        "model": { "type": "string", "description": "Optional model ID to set as active default on the profile" },
                        "active_project": { "type": "string", "description": "Optional project name to set as activeProject" }
                    }
                }
            },
            {
                "name": "s2a_generate_asset",
                "description": "Generate a 2D game asset (item_icon, pixel_sprite, character_card, sprite_sheet, tile_texture, ui_element, free) with optional local GPU background removal, pixel-perfect integer grid quantization, and direct output to a game project path.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string", "description": "Detailed asset description" },
                        "archetype": { "type": "string", "enum": ["item_icon", "pixel_sprite", "character_card", "sprite_sheet", "tile_texture", "ui_element", "free"] },
                        "size": { "type": "string", "description": "Canvas resolution e.g. 1024x1024, 1536x1024, 1024x1536, 1920x1080" },
                        "project": { "type": "string", "description": "Optional Sketch2Asset project folder name (overrides activeProject)" },
                        "profile_id": { "type": "string", "description": "Optional provider profile ID or name (overrides activeProfileId)" },
                        "model": { "type": "string", "description": "Optional model ID (overrides profile default model)" },
                        "style_prompt": { "type": "string", "description": "Optional additional style prompt" },
                        "negative_prompt": { "type": "string", "description": "Optional negative constraints" },
                        "sketch_path": { "type": "string", "description": "Optional reference/sketch image file path" },
                        "auto_remove_bg": { "type": "boolean", "description": "Automatically run local DirectML GPU matting + 3-stage anti-halo after generation (defaults to true for pixel_sprite)" },
                        "pixel_perfect": { "type": "boolean", "description": "Snap pixel art to a strict integer pixel grid with crisp alpha & zero mixels, plus export a 1x native pixel PNG (auto-enabled for pixel_sprite or pixel prompts)" },
                        "pixel_block_size": { "type": "integer", "description": "Optional explicit pixel block size (e.g. 4, 6, 8); auto-detected via edge-span histogram if omitted" },
                        "pixel_grid_guide": { "type": "integer", "description": "Micro-contrast checkerboard canvas cell count along short side (e.g. 16, 32, 48, 64, 96, 128; 0 disables). Auto-defaults to 64 for pixel_sprite to lock cell uniformity and crisp grid-parity cutout." },
                        "pixel_grid_style": { "type": "string", "enum": ["chroma", "neutral"], "description": "Checkerboard canvas style: 'chroma' (soft pastel mint for Matting-free cutout + enclosed hole penetration) or 'neutral' (soft light gray, zero color cast)." },
                        "pixel_palette_colors": { "type": "integer", "description": "Optional perceptual palette color limit (e.g. 16, 24, 32, 48, 64; omit for resolution-aware auto cel-shading, 0 for unlimited raw colors)." },
                        "preserve_vertical_arc": { "type": "boolean", "description": "Default false (Engine In-Place mode: keeps every frame anchored to the character collider/ground origin for Unity/Godot Rigidbody2D). Set true only if you want a static showcase parabolic jump height offset baked inside the sprite canvas." },
                        "output_path": { "type": "string", "description": "Optional destination PNG file path inside the user's game repository" }
                    },
                    "required": ["prompt"]
                }
            },
            {
                "name": "s2a_remove_background",
                "description": "Run local DirectML GPU AI matting (BiRefNet / BEN2 / ISNet) on any local image file with foreground color unmixing, edge choke, and 4px color bleed.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "input_path": { "type": "string", "description": "Absolute path to source image" },
                        "output_path": { "type": "string", "description": "Optional output PNG path (defaults to <input>_nobg.png)" },
                        "model_id": { "type": "string", "description": "birefnet | ben2 | birefnet-hrsod | birefnet-lite | isnet-general-use | isnet-anime" },
                        "choke": { "type": "integer", "description": "Alpha edge choke pixels (0..3, default 1)" }
                    },
                    "required": ["input_path"]
                }
            },
            {
                "name": "s2a_generate_character",
                "description": "Generate character turnaround sheets, identity-locked outfit reskins, animation sprite sheets (with automatic per-frame keyframe choreography, 8-connected island slicing, foot-baseline & horizontal pivot alignment, and pixel-perfect integer grid snapping), or expression grids.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "sub_mode": { "type": "string", "enum": ["turnaround", "outfit", "spritesheet", "expression"] },
                        "prompt": { "type": "string", "description": "Character description or animation action description" },
                        "rows": { "type": "integer", "description": "Optional grid rows for spritesheet or expression (e.g. 2 for 2x3, 1 for 1x6, or 1 with cols=1 for a single portrait expression variant; auto-inferred from prompt if omitted)" },
                        "cols": { "type": "integer", "description": "Optional grid columns for spritesheet or expression (e.g. 3 for 2x3, 6 for 1x6, or 1 with rows=1 for a single portrait expression variant; auto-inferred from prompt if omitted)" },
                        "project": { "type": "string", "description": "Optional Sketch2Asset project folder name (overrides activeProject)" },
                        "profile_id": { "type": "string", "description": "Optional provider profile ID or name (overrides activeProfileId)" },
                        "model": { "type": "string", "description": "Optional model ID (overrides profile default model)" },
                        "style_prompt": { "type": "string", "description": "Optional style instructions" },
                        "negative_prompt": { "type": "string", "description": "Optional negative constraints" },
                        "anchor_image_path": { "type": "string", "description": "Optional base character reference image path" },
                        "action_id": { "type": "string", "description": "Optional 3D stickman action ID (e.g. idle, walk, run, jump, attack, cast, hurt, ko) for spritesheet pose guidance" },
                        "camera_preset": { "type": "string", "description": "Optional 3D camera angle preset (side_2d | hd2d_45 | topdown_34 | topdown_pure)" },
                        "proportion": { "type": "string", "description": "Optional 3D body proportion preset (chibi_2 | chibi_3 | standard_6)" },
                        "weapon_type": { "type": "string", "description": "Optional weapon prop on right hand (none | sword | spear | staff)" },
                        "pose_reference_path": { "type": "string", "description": "Optional pre-rendered 3D stickman pose sheet PNG path" },
                        "preserve_vertical_arc": { "type": "boolean", "description": "Default false (Engine In-Place mode: keeps every frame anchored to the character collider/ground origin for Unity/Godot Rigidbody2D, including jump velocity states). Set true only if you want a static showcase parabolic jump height offset baked inside the sprite canvas." },
                        "size": { "type": "string", "description": "Resolution e.g. 1536x1024 or 1024x1024" },
                        "auto_remove_bg": { "type": "boolean", "description": "Run local GPU matting automatically (defaults to true for spritesheet)" },
                        "pixel_perfect": { "type": "boolean", "description": "Quantize pixel-art sprite sheets onto a strict integer pixel grid (auto-enabled when prompt mentions pixel art)" },
                        "pixel_block_size": { "type": "integer", "description": "Optional explicit pixel block size (e.g. 4, 6, 8)" },
                        "export_frames": { "type": "boolean", "description": "Also export individual aligned frame PNGs into <stem>_frames/frame_01..N.png (default true for spritesheet)" },
                        "output_path": { "type": "string", "description": "Optional output PNG file path" }
                    },
                    "required": ["sub_mode", "prompt"]
                }
            },
            {
                "name": "s2a_list_actions",
                "description": "List all built-in and custom 3D stickman keyframe actions (idle, walk, run, jump, attack, cast, hurt, ko) plus camera, proportion, and weapon presets.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "s2a_edit_action",
                "description": "Create or update a 3D stickman keyframe action clip (camera yaw/pitch/preset, body proportion preset/scales, weapon_type, or bone keyframes) and push live to the Desktop 3D Studio viewport.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action_id": { "type": "string", "description": "Action ID (e.g. 'jump', 'attack', or custom ID)" },
                        "name": { "type": "string", "description": "Display name (Chinese)" },
                        "name_en": { "type": "string", "description": "Display name (English)" },
                        "loop_anim": { "type": "boolean", "description": "Whether the animation loops seamlessly" },
                        "default_rows": { "type": "integer", "description": "Default grid rows" },
                        "default_cols": { "type": "integer", "description": "Default grid columns" },
                        "camera_preset": { "type": "string", "description": "side_2d | hd2d_45 | topdown_34 | topdown_pure" },
                        "yaw": { "type": "number", "description": "Camera yaw angle in degrees (90 = pure 2D side view)" },
                        "pitch": { "type": "number", "description": "Camera pitch angle in degrees (0 = horizontal, 25 = HD-2D, 45 = 3/4 top-down)" },
                        "ortho": { "type": "boolean", "description": "Orthographic projection (default true)" },
                        "zoom": { "type": "number", "description": "Camera zoom factor (0.4..2.5)" },
                        "proportion": { "type": "string", "description": "chibi_2 | chibi_3 | standard_6" },
                        "head_scale": { "type": "number" },
                        "torso_scale": { "type": "number" },
                        "limb_scale": { "type": "number" },
                        "weapon_type": { "type": "string", "description": "none | sword | spear | staff" },
                        "weapon_scale": { "type": "number" },
                        "keyframes": { "type": "array", "description": "Optional array of PoseKeyframe objects { t, rootPos: [x,y,z], bones: { hips: [rx,ry,rz], ... } }" }
                    },
                    "required": ["action_id"]
                }
            },
            {
                "name": "s2a_render_3d_pose",
                "description": "Render a Rows x Cols unlit 3D stickman pose reference sheet PNG for an action_id (with optional camera_preset, yaw, pitch, proportion, weapon_type) via live Desktop Three.js bridge + deterministic 3D software fallback.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action_id": { "type": "string", "description": "Action ID (idle, walk, run, jump, attack, cast, hurt, ko, or custom)" },
                        "rows": { "type": "integer", "description": "Grid rows (default from action clip, e.g. 2)" },
                        "cols": { "type": "integer", "description": "Grid columns (default from action clip, e.g. 3)" },
                        "width": { "type": "integer", "description": "Canvas width in px (default 1536)" },
                        "height": { "type": "integer", "description": "Canvas height in px (default 1024)" },
                        "camera_preset": { "type": "string", "description": "side_2d | hd2d_45 | topdown_34 | topdown_pure" },
                        "yaw": { "type": "number", "description": "Optional camera yaw override in degrees" },
                        "pitch": { "type": "number", "description": "Optional camera pitch override in degrees" },
                        "proportion": { "type": "string", "description": "chibi_2 | chibi_3 | standard_6" },
                        "weapon_type": { "type": "string", "description": "none | sword | spear | staff" },
                        "output_path": { "type": "string", "description": "Optional output PNG file path" }
                    },
                    "required": ["action_id"]
                }
            },
            {
                "name": "s2a_edit_region",
                "description": "Modify a specific rectangular region [x, y, w, h] of an existing game asset image according to an instruction.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "input_path": { "type": "string", "description": "Path to original image" },
                        "x": { "type": "integer" },
                        "y": { "type": "integer" },
                        "w": { "type": "integer" },
                        "h": { "type": "integer" },
                        "instruction": { "type": "string", "description": "What to change in this region" },
                        "profile_id": { "type": "string", "description": "Optional provider profile ID or name" },
                        "model": { "type": "string", "description": "Optional model ID override" },
                        "output_path": { "type": "string", "description": "Optional output PNG path" }
                    },
                    "required": ["input_path", "instruction"]
                }
            },
            {
                "name": "s2a_list_assets",
                "description": "List recent generated game assets from the Sketch2Asset library.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "limit": { "type": "integer" }
                    }
                }
            },
            {
                "name": "s2a_decompose_status",
                "description": "Inspect local Layer Decompose Workshop (See-Through) readiness, GPU/VRAM info, extension folder, disk free space, model availability, plus activeJob live progress and completed result for async s2a_decompose_character tasks.",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            },
            {
                "name": "s2a_decompose_character",
                "description": "Decompose a single 2D character portrait into up to 23 occluded/inpainted semantic layers (front hair, back hair, face, eyes, topwear, etc.) plus a depth-sorted layered PSD and PNG parts. Asynchronous by default (async_mode: true) to prevent 3-minute MCP timeouts: returns taskId immediately, then poll s2a_decompose_status until activeJob.status is 'completed', 'cancelled', or 'failed'.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "input_path": { "type": "string", "description": "Absolute path to source character portrait PNG/JPG" },
                        "project": { "type": "string", "description": "Optional Sketch2Asset project folder name" },
                        "resolution": { "type": "integer", "description": "Inference resolution (896 fast, 1024 balanced default, 1280 high)" },
                        "steps": { "type": "integer", "description": "Diffusion steps (16..30, default 20)" },
                        "seed": { "type": "integer", "description": "Random seed (default 42)" },
                        "quant_mode": { "type": "string", "enum": ["nf4", "bf16"], "description": "Quantization profile (default nf4 ~6.7GB VRAM)" },
                        "tblr_split": { "type": "boolean", "description": "Split paired parts into left/right components (default true)" },
                        "auto_remove_bg": { "type": "boolean", "description": "Auto remove opaque solid background via BiRefNet before decomposing (default true; fast-skips BiRefNet automatically when image already has transparent alpha)" },
                        "cpu_offload": { "type": "boolean", "description": "Enable accelerate CPU offload for <8GB VRAM GPUs" },
                        "group_offload": { "type": "string", "enum": ["auto", "on", "off"], "description": "Group offload mode to prevent Windows shared-memory paging (default auto)" },
                        "cool_ms": { "type": "integer", "description": "Thermal cool-down sleep in ms per diffusion step (0..500, default 60 enabled for GPU protection; set 0 to disable)" },
                        "async_mode": { "type": "boolean", "description": "Default true: start decomposition asynchronously in Sketch2Asset desktop and return immediately with taskId (prevents 3-minute MCP timeout). Poll s2a_decompose_status for live progress and final layers/PSD result. Set false only if you explicitly want a blocking call." }
                    },
                    "required": ["input_path"]
                }
            }
        ]
    })
}

fn emit_mcp_ui(app: &tauri::AppHandle, payload: Value) {
    let _ = app.emit("mcp-ui-event", payload);
}

fn resolve_tool_model(state: &AppState, args: &Value) -> String {
    let settings = state.settings.lock().unwrap();
    let profile_query = args
        .get("profile_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&settings.active_profile_id);

    let prof = settings.profiles.iter().find(|p| {
        p.id.eq_ignore_ascii_case(profile_query)
            || p.name.eq_ignore_ascii_case(profile_query)
            || p.name
                .to_lowercase()
                .contains(&profile_query.to_lowercase())
    });

    if let Some(explicit) = args
        .get("model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return explicit.to_string();
    }

    if let Some(p) = prof {
        if !p.api_model.trim().is_empty() {
            return p.api_model.clone();
        }
        return p.models.first().cloned().unwrap_or_default();
    }
    String::new()
}

pub async fn execute_tool_with_desktop(
    app: &tauri::AppHandle,
    tool_name: &str,
    args: &Value,
    task_id: &str,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> AppResult<Value> {
    let state = app.state::<AppState>();
    state.reload_settings_from_disk();

    match tool_name {
        "s2a_status" => {
            let mut val = exec_status(&state).await?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert("desktopBridgeConnected".to_string(), Value::Bool(true));
            }
            Ok(val)
        }
        "s2a_decompose_status" => exec_decompose_status(&state).await,
        "s2a_list_assets" => exec_list_assets(&state, args).await,
        "s2a_list_actions" => exec_list_actions(&state).await,
        "s2a_create_project" => {
            let val = exec_create_project(&state, args).await?;
            let pname = val
                .get("project")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            emit_mcp_ui(
                app,
                json!({
                    "kind": "settings_synced",
                    "toast": format!("AI Agent 已创建/更新项目：{}", pname),
                }),
            );
            Ok(val)
        }
        "s2a_switch_profile" => {
            let val = exec_switch_profile(&state, args).await?;
            emit_mcp_ui(
                app,
                json!({
                    "kind": "settings_synced",
                    "toast": "AI Agent 已切换模型/项目配置",
                }),
            );
            Ok(val)
        }
        "s2a_generate_asset" => {
            let prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let archetype = args
                .get("archetype")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("item_icon")
                .to_string();
            let size = args
                .get("size")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("1024x1024")
                .to_string();
            let resolved_model = resolve_tool_model(&state, args);

            let explicit_proj = args
                .get("project")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let target_proj = if let Some(ref ep) = explicit_proj {
                let mut switched = false;
                {
                    let mut guard = state.settings.lock().unwrap();
                    if guard.active_project != *ep {
                        guard.active_project = ep.clone();
                        switched = true;
                    }
                }
                if switched {
                    let _ = state.persist_settings();
                    emit_mcp_ui(app, json!({ "kind": "settings_synced" }));
                }
                ep.clone()
            } else {
                state.settings.lock().unwrap().active_project.clone()
            };

            emit_mcp_ui(
                app,
                json!({
                    "kind": "generate_started",
                    "taskId": task_id,
                    "prompt": prompt,
                    "model": resolved_model,
                    "archetype": archetype,
                    "size": size,
                    "project": target_proj,
                }),
            );

            let res = tokio::select! {
                r = exec_generate_asset(&state, args) => r,
                _ = cancel_rx.changed() => {
                    emit_mcp_ui(app, json!({
                        "kind": "generate_cancelled",
                        "taskId": task_id,
                    }));
                    return Err(AppError::new(
                        AppErrorCode::Cancelled,
                        "Task cancelled by user in Sketch2Asset UI",
                    ));
                }
            };

            match res {
                Ok(val) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "generate_completed",
                            "taskId": task_id,
                            "asset": val.get("asset").cloned(),
                        }),
                    );
                    Ok(val)
                }
                Err(e) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "generate_failed",
                            "taskId": task_id,
                            "error": e.message,
                        }),
                    );
                    Err(e)
                }
            }
        }
        "s2a_generate_character" => {
            let sub_mode = args
                .get("sub_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("spritesheet")
                .to_string();
            let prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let rows = args.get("rows").and_then(|v| v.as_u64());
            let cols = args.get("cols").and_then(|v| v.as_u64());
            let anchor_path = args
                .get("anchor_image_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let action_id = args
                .get("action_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let resolved_model = resolve_tool_model(&state, args);

            emit_mcp_ui(
                app,
                json!({
                    "kind": "character_started",
                    "taskId": task_id,
                    "subMode": sub_mode,
                    "prompt": prompt,
                    "model": resolved_model,
                    "rows": rows,
                    "cols": cols,
                    "anchorPath": anchor_path,
                    "actionId": action_id,
                }),
            );

            let res = tokio::select! {
                r = exec_generate_character(&state, args) => r,
                _ = cancel_rx.changed() => {
                    emit_mcp_ui(app, json!({
                        "kind": "character_cancelled",
                        "taskId": task_id,
                    }));
                    return Err(AppError::new(
                        AppErrorCode::Cancelled,
                        "Character task cancelled by user in Sketch2Asset UI",
                    ));
                }
            };

            match res {
                Ok(val) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "character_completed",
                            "taskId": task_id,
                            "subMode": sub_mode,
                            "asset": val.get("asset").cloned(),
                            "poseGuidePath": val.get("poseGuidePath").cloned(),
                        }),
                    );
                    Ok(val)
                }
                Err(e) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "character_failed",
                            "taskId": task_id,
                            "error": e.message,
                        }),
                    );
                    Err(e)
                }
            }
        }
        "s2a_remove_background" => {
            let input_path = args
                .get("input_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let model_id = args
                .get("model_id")
                .and_then(|v| v.as_str())
                .unwrap_or("birefnet")
                .to_string();

            emit_mcp_ui(
                app,
                json!({
                    "kind": "studio_started",
                    "taskId": task_id,
                    "op": "matting",
                    "inputPath": input_path,
                    "modelId": model_id,
                }),
            );

            let app_clone = app.clone();
            let args_clone = args.clone();
            let cancel_bg = cancel_rx.clone();
            let mut join = tokio::task::spawn_blocking(move || {
                let st = app_clone.state::<AppState>();
                exec_remove_background_sync(st.inner(), &args_clone, Some(&cancel_bg))
            });

            let res = tokio::select! {
                joined = &mut join => {
                    joined.unwrap_or_else(|e| Err(AppError::new(AppErrorCode::Internal, e.to_string())))
                }
                _ = cancel_rx.changed() => {
                    emit_mcp_ui(app, json!({
                        "kind": "studio_cancelled",
                        "taskId": task_id,
                        "op": "matting",
                    }));
                    return Err(AppError::new(
                        AppErrorCode::Cancelled,
                        "Matting task cancelled by user in Sketch2Asset UI",
                    ));
                }
            };

            match res {
                Ok(val) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "studio_completed",
                            "taskId": task_id,
                            "op": "matting",
                            "outputPath": val.get("outputPath").cloned(),
                        }),
                    );
                    Ok(val)
                }
                Err(e) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "studio_failed",
                            "taskId": task_id,
                            "op": "matting",
                            "error": e.message,
                        }),
                    );
                    Err(e)
                }
            }
        }
        "s2a_edit_region" => {
            let input_path = args
                .get("input_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let instruction = args
                .get("instruction")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let x = args.get("x").and_then(|v| v.as_i64()).unwrap_or(0);
            let y = args.get("y").and_then(|v| v.as_i64()).unwrap_or(0);
            let w = args.get("w").and_then(|v| v.as_i64()).unwrap_or(256);
            let h = args.get("h").and_then(|v| v.as_i64()).unwrap_or(256);

            emit_mcp_ui(
                app,
                json!({
                    "kind": "studio_started",
                    "taskId": task_id,
                    "op": "region_edit",
                    "inputPath": input_path,
                    "x": x,
                    "y": y,
                    "w": w,
                    "h": h,
                    "instruction": instruction,
                }),
            );

            let res = tokio::select! {
                r = exec_edit_region(&state, args) => r,
                _ = cancel_rx.changed() => {
                    emit_mcp_ui(app, json!({
                        "kind": "studio_cancelled",
                        "taskId": task_id,
                        "op": "region_edit",
                    }));
                    return Err(AppError::new(
                        AppErrorCode::Cancelled,
                        "Region edit cancelled by user in Sketch2Asset UI",
                    ));
                }
            };

            match res {
                Ok(val) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "studio_completed",
                            "taskId": task_id,
                            "op": "region_edit",
                            "outputPath": val.get("outputPath").cloned(),
                        }),
                    );
                    Ok(val)
                }
                Err(e) => {
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "studio_failed",
                            "taskId": task_id,
                            "op": "region_edit",
                            "error": e.message,
                        }),
                    );
                    Err(e)
                }
            }
        }
        "s2a_decompose_character" => {
            let input_path = args
                .get("input_path")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::new(AppErrorCode::InvalidInput, "input_path is required"))?
                .to_string();

            if !Path::new(&input_path).is_file() {
                return Err(AppError::new(
                    AppErrorCode::NotFound,
                    format!("输入图像不存在: {}", input_path),
                ));
            }
            let env_status = crate::decompose::get_decompose_env_status(&state);
            if !env_status.ready {
                return Err(AppError::new(
                    AppErrorCode::InvalidInput,
                    "拆图扩展尚未安装就绪，请先在「拆图工坊」配置目录并完成扩展与权重下载",
                ));
            }

            let resolution = args
                .get("resolution")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let steps = args
                .get("steps")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let group_offload_str = args
                .get("group_offload")
                .and_then(|v| v.as_str())
                .unwrap_or("auto")
                .to_string();
            let cool_ms_opt = Some(
                args.get("cool_ms")
                    .and_then(|v| v.as_u64())
                    .map(|n| (n as u32).min(500))
                    .unwrap_or(60),
            );
            let async_mode = args
                .get("async_mode")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let res_val = resolution.unwrap_or(1024).clamp(768, 1536);
            let steps_val = steps.unwrap_or(20).clamp(10, 50);
            let cool_val = cool_ms_opt.unwrap_or(60);
            let active_proj = args
                .get("project")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| state.settings.lock().unwrap().active_project.clone());

            let opts = crate::decompose::RunDecomposeOptions {
                input_path: input_path.clone(),
                project: args
                    .get("project")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                resolution,
                steps,
                seed: args.get("seed").and_then(|v| v.as_u64()),
                quant_mode: args
                    .get("quant_mode")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                tblr_split: args.get("tblr_split").and_then(|v| v.as_bool()),
                auto_remove_bg: args.get("auto_remove_bg").and_then(|v| v.as_bool()),
                cpu_offload: args.get("cpu_offload").and_then(|v| v.as_bool()),
                group_offload: Some(group_offload_str.clone()),
                cool_ms: cool_ms_opt,
            };

            let claim_id = if async_mode {
                let uid = uuid::Uuid::new_v4().simple().to_string();
                format!("mcp_decompose_{}", &uid[..8])
            } else {
                task_id.to_string()
            };

            if let Err(cur) = state.try_start_decompose_tracker(crate::state::DecomposeJobTracker {
                task_id: claim_id.clone(),
                status: "running".to_string(),
                input_path: input_path.clone(),
                project: active_proj.clone(),
                resolution: res_val,
                steps: steps_val,
                cool_ms: cool_val,
                stage: "prepare".to_string(),
                percent: 1,
                message: if async_mode {
                    "正在初始化异步拆图任务...".to_string()
                } else {
                    "正在初始化拆图任务...".to_string()
                },
                started_at_ms: chrono::Utc::now().timestamp_millis(),
                finished_at_ms: None,
                error: None,
                result: None,
            }) {
                let mut cur_val = serde_json::to_value(&cur).unwrap_or(Value::Null);
                if let Some(tobj) = cur_val.as_object_mut() {
                    let elapsed = (((chrono::Utc::now().timestamp_millis() - cur.started_at_ms).max(0) as f64) / 100.0).round() / 10.0;
                    tobj.insert("elapsedSec".to_string(), json!(elapsed));
                }
                return Ok(json!({
                    "accepted": false,
                    "status": "already_running",
                    "activeJob": cur_val,
                    "pollTool": "s2a_decompose_status",
                    "message": "Another decompose job is already running. Poll s2a_decompose_status to inspect progress."
                }));
            }

            if async_mode {
                let bg_task_id = claim_id;
                let mut bg_cancel_rx = state.register_mcp_task(&bg_task_id);

                emit_mcp_ui(
                    app,
                    json!({
                        "kind": "decompose_started",
                        "taskId": bg_task_id,
                        "inputPath": input_path,
                        "resolution": res_val,
                        "steps": steps_val,
                    }),
                );

                let app_bg = app.clone();
                let bg_id_clone = bg_task_id.clone();
                tokio::spawn(async move {
                    let app_worker = app_bg.clone();
                    let mut join = tokio::task::spawn_blocking(move || {
                        let st = app_worker.state::<AppState>();
                        crate::decompose::run_decompose_blocking(Some(&app_worker), st.inner(), opts)
                    });

                    let res = tokio::select! {
                        joined = &mut join => {
                            joined.unwrap_or_else(|e| Err(AppError::new(AppErrorCode::Internal, format!("Decompose task panicked: {}", e))))
                        }
                        _ = bg_cancel_rx.changed() => {
                            crate::decompose::cancel_decompose_run();
                            let st = app_bg.state::<AppState>();
                            st.finish_decompose_tracker(&bg_id_clone, "cancelled", None, Some("Decompose cancelled by user".to_string()));
                            emit_mcp_ui(&app_bg, json!({
                                "kind": "decompose_cancelled",
                                "taskId": bg_id_clone,
                            }));
                            st.unregister_mcp_task(&bg_id_clone);
                            return;
                        }
                    };

                    let st = app_bg.state::<AppState>();
                    match res {
                        Ok(job) => {
                            st.finish_decompose_tracker(&bg_id_clone, "completed", Some(job.clone()), None);
                            let job_val = serde_json::to_value(&job).unwrap_or_default();
                            emit_mcp_ui(
                                &app_bg,
                                json!({
                                    "kind": "decompose_completed",
                                    "taskId": bg_id_clone,
                                    "job": job_val,
                                }),
                            );
                        }
                        Err(e) => {
                            let msg_lower = e.message.to_lowercase();
                            if msg_lower.contains("cancel") || e.message.contains("中止") {
                                st.finish_decompose_tracker(&bg_id_clone, "cancelled", None, Some(e.message));
                                emit_mcp_ui(
                                    &app_bg,
                                    json!({
                                        "kind": "decompose_cancelled",
                                        "taskId": bg_id_clone,
                                    }),
                                );
                            } else {
                                st.finish_decompose_tracker(&bg_id_clone, "failed", None, Some(e.message.clone()));
                                emit_mcp_ui(
                                    &app_bg,
                                    json!({
                                        "kind": "decompose_failed",
                                        "taskId": bg_id_clone,
                                        "error": e.message,
                                    }),
                                );
                            }
                        }
                    }
                    st.unregister_mcp_task(&bg_id_clone);
                });

                return Ok(json!({
                    "accepted": true,
                    "async": true,
                    "status": "running",
                    "taskId": bg_task_id,
                    "inputPath": input_path,
                    "resolution": res_val,
                    "steps": steps_val,
                    "coolMs": cool_val,
                    "groupOffload": group_offload_str,
                    "pollTool": "s2a_decompose_status",
                    "message": format!("Decompose job started asynchronously in Sketch2Asset desktop with thermal cool protection (cool_ms={}). Call s2a_decompose_status periodically until activeJob.status is 'completed', 'cancelled', or 'failed'.", cool_val)
                }));
            }

            emit_mcp_ui(
                app,
                json!({
                    "kind": "decompose_started",
                    "taskId": task_id,
                    "inputPath": input_path,
                    "resolution": res_val,
                    "steps": steps_val,
                }),
            );

            let app_clone = app.clone();
            let mut join = tokio::task::spawn_blocking(move || {
                let st = app_clone.state::<AppState>();
                crate::decompose::run_decompose_blocking(Some(&app_clone), st.inner(), opts)
            });

            let res = tokio::select! {
                joined = &mut join => {
                    joined.unwrap_or_else(|e| Err(AppError::new(AppErrorCode::Internal, format!("Decompose task panicked: {}", e))))
                }
                _ = cancel_rx.changed() => {
                    crate::decompose::cancel_decompose_run();
                    state.finish_decompose_tracker(task_id, "cancelled", None, Some("Decompose cancelled by user".to_string()));
                    emit_mcp_ui(app, json!({
                        "kind": "decompose_cancelled",
                        "taskId": task_id,
                    }));
                    return Err(AppError::new(
                        AppErrorCode::Cancelled,
                        "Decompose cancelled by user in Sketch2Asset UI",
                    ));
                }
            };

            match res {
                Ok(job) => {
                    state.finish_decompose_tracker(task_id, "completed", Some(job.clone()), None);
                    let job_val = serde_json::to_value(&job).unwrap_or_default();
                    emit_mcp_ui(
                        app,
                        json!({
                            "kind": "decompose_completed",
                            "taskId": task_id,
                            "job": job_val.clone(),
                        }),
                    );
                    Ok(job_val)
                }
                Err(e) => {
                    let msg_lower = e.message.to_lowercase();
                    if msg_lower.contains("cancel") || e.message.contains("中止") {
                        state.finish_decompose_tracker(task_id, "cancelled", None, Some(e.message.clone()));
                        emit_mcp_ui(
                            app,
                            json!({
                                "kind": "decompose_cancelled",
                                "taskId": task_id,
                            }),
                        );
                    } else {
                        state.finish_decompose_tracker(task_id, "failed", None, Some(e.message.clone()));
                        emit_mcp_ui(
                            app,
                            json!({
                                "kind": "decompose_failed",
                                "taskId": task_id,
                                "error": e.message,
                            }),
                        );
                    }
                    Err(e)
                }
            }
        }
        "s2a_edit_action" => {
            let val = exec_edit_action(&state, args).await?;
            emit_mcp_ui(
                app,
                json!({
                    "kind": "pose_updated",
                    "actionId": args.get("action_id").cloned(),
                }),
            );
            Ok(val)
        }
        "s2a_render_3d_pose" => {
            let val = exec_render_3d_pose(&state, args, Some(app)).await?;
            emit_mcp_ui(
                app,
                json!({
                    "kind": "pose_updated",
                    "actionId": val.get("actionId").cloned(),
                    "posePath": val.get("filePath").cloned(),
                }),
            );
            Ok(val)
        }
        _ => Err(AppError::new(
            AppErrorCode::NotFound,
            format!("Unknown tool: {}", tool_name),
        )),
    }
}

pub async fn run_mcp_stdio_loop() -> AppResult<()> {
    let app_data_dir = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("com.sketch2asset.app");
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications (no id) do not expect a response
        let Some(req_id) = id else {
            continue;
        };

        let response = match method {
            "initialize" => {
                let client_proto = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2024-11-05");
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": client_proto,
                        "capabilities": {
                            "tools": {}
                        },
                        "serverInfo": {
                            "name": "sketch2asset",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": mcp_tools_schema()
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

                let res = bridge::forward_tool_call(&app_data_dir, tool_name, &args).await;

                match res {
                    Ok(val) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{
                                "type": "text",
                                "text": serde_json::to_string_pretty(&val).unwrap_or_default()
                            }],
                            "isError": false
                        }
                    }),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{
                                "type": "text",
                                "text": format!("Error [{:?}]: {}", err.code, err.message)
                            }],
                            "isError": true
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {}", method)
                }
            }),
        };

        if let Ok(serialized) = serde_json::to_string(&response) {
            let _ = writeln!(stdout, "{}", serialized);
            let _ = stdout.flush();
        }
    }

    Ok(())
}

pub async fn run_cli_args(args: &[String]) -> AppResult<()> {
    let state = init_standalone_state()?;
    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");

    let mut map = serde_json::Map::new();
    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--remove-bg" => {
                map.insert("auto_remove_bg".to_string(), Value::Bool(true));
                i += 1;
            }
            "--prompt" | "-p" if i + 1 < args.len() => {
                map.insert("prompt".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--archetype" | "-a" if i + 1 < args.len() => {
                map.insert("archetype".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--size" | "-s" if i + 1 < args.len() => {
                map.insert("size".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--project" if i + 1 < args.len() => {
                map.insert("project".to_string(), Value::String(args[i + 1].clone()));
                map.insert("name".to_string(), Value::String(args[i + 1].clone()));
                map.insert(
                    "active_project".to_string(),
                    Value::String(args[i + 1].clone()),
                );
                i += 2;
            }
            "--profile" if i + 1 < args.len() => {
                map.insert("profile_id".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--style" if i + 1 < args.len() => {
                map.insert("style_prompt".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--output" | "-o" if i + 1 < args.len() => {
                map.insert("output_path".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--input" | "-i" if i + 1 < args.len() => {
                map.insert("input_path".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--model" | "-m" if i + 1 < args.len() => {
                map.insert("model_id".to_string(), Value::String(args[i + 1].clone()));
                map.insert("model".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--mode" if i + 1 < args.len() => {
                map.insert("sub_mode".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--anchor" if i + 1 < args.len() => {
                map.insert(
                    "anchor_image_path".to_string(),
                    Value::String(args[i + 1].clone()),
                );
                map.insert("sketch_path".to_string(), Value::String(args[i + 1].clone()));
                i += 2;
            }
            "--choke" if i + 1 < args.len() => {
                let c = args[i + 1].parse::<u64>().unwrap_or(1);
                map.insert("choke".to_string(), Value::Number(c.into()));
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

    state.reload_settings_from_disk();
    let val_obj = Value::Object(map);
    let out = match sub {
        "status" => exec_status(&state).await?,
        "create-project" => exec_create_project(&state, &val_obj).await?,
        "switch-profile" => exec_switch_profile(&state, &val_obj).await?,
        "generate" => exec_generate_asset(&state, &val_obj).await?,
        "matting" => exec_remove_background(&state, &val_obj).await?,
        "character" => exec_generate_character(&state, &val_obj).await?,
        "list-assets" => exec_list_assets(&state, &val_obj).await?,
        _ => {
            return Err(AppError::new(
                AppErrorCode::InvalidInput,
                format!(
                    "Unknown CLI subcommand '{}'. Use: status | create-project | switch-profile | generate | matting | character | list-assets",
                    sub
                ),
            ))
        }
    };

    println!(
        "{}",
        serde_json::to_string_pretty(&out).unwrap_or_default()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_mcp_background_prompt_rules() {
        let char_bg = resolve_mcp_background_prompt("character_card", true);
        assert!(char_bg.contains("#FFFFFF"));
        assert!(char_bg.contains("zero vignette"));
        assert!(char_bg.contains("zero radial or studio gradients"));

        let tile_bg = resolve_mcp_background_prompt("tile_texture", false);
        assert!(tile_bg.contains("seamless edge-to-edge"));

        let tile_cutout_bg = resolve_mcp_background_prompt("tile_texture", true);
        assert!(tile_cutout_bg.contains("#FFFFFF"));
    }

    #[test]
    fn test_build_character_generate_args_spritesheet_and_anchor() {
        let args = json!({
            "sub_mode": "spritesheet",
            "prompt": "knight sword slash 2x3",
            "anchor_image_path": "  C:/tmp/hero_anchor.png  "
        });
        let merged = build_character_generate_args(&args).unwrap();
        assert_eq!(merged["align_spritesheet"], Value::Bool(true));
        assert_eq!(merged["sprite_rows"], json!(2));
        assert_eq!(merged["sprite_cols"], json!(3));
        assert_eq!(merged["sketch_path"], json!("C:/tmp/hero_anchor.png"));
        assert_eq!(merged["size"], json!("1536x1024"));

        let blank_anchor_args = json!({
            "sub_mode": "turnaround",
            "prompt": "silver knight",
            "anchor_image_path": "   "
        });
        let merged_turnaround = build_character_generate_args(&blank_anchor_args).unwrap();
        assert!(merged_turnaround.get("sketch_path").is_none());
        let p = merged_turnaround["prompt"].as_str().unwrap();
        assert!(p.contains("pure flat #FFFFFF white background"));
        assert!(p.contains("zero vignette"));
    }

    #[test]
    fn test_3d_pose_guide_does_not_false_trigger_preserve_vertical_arc() {
        for (act, prompt) in [
            ("idle", "待机呼吸 2x3"),
            ("run", "移动奔跑 2x3"),
            ("attack", "挥砍攻击 2x3"),
            ("ko", "死亡倒地 2x3"),
        ] {
            let args = json!({
                "sub_mode": "spritesheet",
                "action_id": act,
                "prompt": prompt
            });
            let merged = build_character_generate_args(&args).unwrap();
            assert_eq!(
                merged["preserve_vertical_arc"],
                Value::Bool(false),
                "Grounded action '{}' must have preserve_vertical_arc == false",
                act
            );
        }

        let jump_args = json!({
            "sub_mode": "spritesheet",
            "action_id": "jump",
            "prompt": "跳跃腾空 2x3"
        });
        let merged_jump = build_character_generate_args(&jump_args).unwrap();
        assert_eq!(
            merged_jump["preserve_vertical_arc"],
            Value::Bool(false),
            "By default, even jump uses Engine In-Place Collider-Locked mode (preserve_vertical_arc == false)"
        );

        let showcase_jump_args = json!({
            "sub_mode": "spritesheet",
            "action_id": "jump",
            "prompt": "跳跃腾空 2x3",
            "preserve_vertical_arc": true
        });
        let merged_showcase = build_character_generate_args(&showcase_jump_args).unwrap();
        assert_eq!(merged_showcase["preserve_vertical_arc"], Value::Bool(true));

        let guide_suffix = "3D POSE SHEET STRUCTURAL GUIDE: Follow the provided 2x3 3D stickman pose reference grid cell-by-cell (matching camera perspective, vertical root posture height, crouch depth, and left/right limb & weapon orientation) while painting the full detailed character in the requested art style (do NOT draw stickman geometry or dashed guide lines in the final output).";
        assert!(!postprocess::is_airborne_motion(guide_suffix));
    }

    #[test]
    fn test_mcp_sprite_sheet_schema_and_expression_variants() {
        let schema = mcp_tools_schema();
        let tools = schema["tools"].as_array().unwrap();
        let gen_asset_tool = tools
            .iter()
            .find(|t| t["name"] == "s2a_generate_asset")
            .expect("s2a_generate_asset tool present");
        let archetypes = gen_asset_tool["inputSchema"]["properties"]["archetype"]["enum"]
            .as_array()
            .unwrap();
        assert!(
            archetypes.iter().any(|v| v == "sprite_sheet"),
            "sprite_sheet must be present in s2a_generate_asset archetype enum"
        );
        assert!(default_archetype_prompt("sprite_sheet").contains("Sprite Sheet"));

        let single_expr = build_character_generate_args(&json!({
            "sub_mode": "expression",
            "prompt": "happy bright smile",
            "rows": 1,
            "cols": 1
        }))
        .unwrap();
        let single_prompt = single_expr["prompt"].as_str().unwrap();
        assert!(single_prompt.starts_with("Single Full Character Expression Variant:"));
        assert!(single_prompt.contains("changing ONLY the facial expression and emotion as requested"));
        assert_eq!(single_expr["archetype"], json!("character_card"));

        let default_grid_expr = build_character_generate_args(&json!({
            "sub_mode": "expression",
            "prompt": "happy, angry, sad, surprised"
        }))
        .unwrap();
        let default_grid_prompt = default_grid_expr["prompt"].as_str().unwrap();
        assert!(default_grid_prompt.starts_with("2x2 Character Expression Sheet Grid: 4 distinct facial expressions"));

        let custom_grid_expr = build_character_generate_args(&json!({
            "sub_mode": "expression",
            "prompt": "6 battle emotions",
            "rows": 2,
            "cols": 3
        }))
        .unwrap();
        let custom_grid_prompt = custom_grid_expr["prompt"].as_str().unwrap();
        assert!(custom_grid_prompt.starts_with("2x3 Character Expression Sheet Grid: 6 distinct facial expressions"));

        let sheet_args = build_character_generate_args(&json!({
            "sub_mode": "spritesheet",
            "prompt": "slash attack 2x3"
        }))
        .unwrap();
        assert_eq!(sheet_args["archetype"], json!("sprite_sheet"));
    }
}
