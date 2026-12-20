#![cfg_attr(windows, windows_subsystem = "windows")]

mod artwork;
mod bilibili;
mod catalog;
mod controller;
mod danmaku;
mod design;
mod desktop;
mod discovery;
mod history;
mod model;
mod online;
#[cfg(windows)]
mod pc_danmaku;
mod pipeline;
mod protocol;
mod server;
mod sources;
mod track_window;

use anyhow::Result;
use std::{path::PathBuf, sync::Arc};

fn root_path() -> Result<PathBuf> {
    if let Ok(root) = std::env::var("RIFE_ROOT") {
        return Ok(root.into());
    }
    if let Ok(mut exe) = std::env::current_exe() {
        exe.pop();
        for p in exe.ancestors() {
            if p.join("resources/mpv/status.lua").is_file() {
                return Ok(p.into());
            }
            let package = p.join("dist/rife-desktop");
            if package.join("resources/mpv/status.lua").is_file() {
                return Ok(package);
            }
        }
    }
    anyhow::bail!("Desktop package is incomplete; run tools/build_rust.ps1 -Release")
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "rife 2.0.0 — Rust / CPUI\nrife [--headless] [--port PORT] [--bind IP]\nrife --check\nrife protocol URI\nrife protocol install\nRIFE_ROOT overrides the portable application directory."
        );
        return Ok(());
    }
    #[cfg(windows)]
    if args.first().is_some_and(|a| a == "--pc-danmaku") {
        return pc_danmaku::run(&args[1..]);
    }
    if args.iter().any(|a| a == "--contract") {
        let settings = model::Settings::default();
        println!(
            "{}",
            serde_json::json!({"ui":"cpui","controller":"rust","catalog_sources":["hongguo","sorani"],"catalog_columns":4,"episode_click_play":true,"series_queue":true,"next_episode_prebuffer":true,"history_opens_episodes":true,"source_parallel_requests":true,"progressive_details":true,"recommendation_reuse_cache":true,"hongguo_default":"recommendation","cover_score":true,"visible_cover_loading":true,"catalog_infinite_scroll":true,"hongguo_seasons":true,"hongguo_danmaku":true,"persistent_queue_sidebar":true,"catalog_card_click":true,"episode_badge_background":false,"bounded_page_width":true,"catalog_category_selection":true,"source_history_categories":["hongguo","sorani"],"max_source_fps":settings.max_source_fps,"interpolation":settings.interpolation,"ratio_23976":model::ratio(24000./1001.,&settings)?,"protocol":1,"transport":"mpegts","python_runtime":false,"backend":"cuda-native","model":settings.model,"models":["rife-v4.25","rife-v4.22-lite"]})
        );
        return Ok(());
    }
    let root = root_path()?;
    if args.first().is_some_and(|a| a == "protocol") {
        return protocol::run(&root, &args[1..]);
    }
    if args.iter().any(|a| a == "--check") {
        return pipeline::check(&root);
    }
    let port = args
        .windows(2)
        .find(|a| a[0] == "--port")
        .map(|a| a[1].parse())
        .transpose()?
        .unwrap_or(10000u16);
    let bind = args
        .windows(2)
        .find(|a| a[0] == "--bind")
        .map(|a| a[1].as_str())
        .unwrap_or("0.0.0.0");
    let controller = Arc::new(controller::Controller::open(root)?);
    if let Some(id) = args
        .windows(2)
        .find(|a| a[0] == "--open-item")
        .map(|a| a[1].clone())
    {
        let c = controller.clone();
        std::thread::spawn(move || {
            if let Err(e) = c.play(Some(id), 0, None) {
                eprintln!("Protocol play failed: {e:#}");
            }
        });
    }
    if let Some(path) = args
        .windows(2)
        .find(|a| a[0] == "--render-preview")
        .map(|a| a[1].clone())
    {
        return desktop::render_preview(controller, port, std::path::Path::new(&path));
    }
    controller.monitor();
    let runtime = tokio::runtime::Runtime::new()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind((bind, port)))?;
    let actual_port = listener.local_addr()?.port();
    if let Err(error) = runtime.block_on(discovery::start(bind, actual_port)) {
        eprintln!(
            "LAN discovery unavailable on UDP {}: {error}",
            discovery::PORT
        );
    }
    let app = server::router(controller.clone());
    runtime.spawn(async move {
        let service = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
        if let Err(error) = axum::serve(listener, service).await {
            eprintln!("API server: {error}");
        }
    });
    println!("rife Rust API listening on {bind}:{port}; browser UI disabled");
    if args.iter().any(|a| a == "--headless") {
        runtime.block_on(tokio::signal::ctrl_c())?;
    } else {
        desktop::run(controller.clone(), port)?;
    }
    controller.stop()?;
    Ok(())
}
