mod aa_search;
mod constants;
mod converter;
mod dogbox_lite;
mod doggypastebin;
mod favicon;
mod handlers;
mod honeypot_db;
mod markdown;
mod markov;
mod mc_status;
mod rate_limit;
mod models;
mod rss;
mod saa_search;
mod schizo_rng;
mod timer;
mod twitch_icon_gen;
mod twitch_emote_gen;

use axum::{
    extract::DefaultBodyLimit,
    middleware,
    response::Redirect,
    routing::{get, post},
    Router,
};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower_http::{compression::CompressionLayer, services::{ServeDir, ServeFile}, trace::TraceLayer};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

#[derive(OpenApi)]
#[openapi(
    paths(
        handlers::start_timer,
        handlers::cancel_timer,
        handlers::timer_status,
        handlers::convert_mp4_to_mp3,
        handlers::download_converted_file,
        handlers::generate_twitch_icons,
        handlers::download_twitch_icon_pack,
        handlers::generate_twitch_emotes,
        handlers::download_twitch_emote_pack,
        handlers::markov_babble_honeypot,
        handlers::honeypot_hits_api,
        handlers::honeypot_config_api,
    ),
    components(
        schemas(
            timer::StartTimerRequest,
            timer::StartTimerResponse,
            timer::TimerStatusResponse,
            converter::ConvertResponse,
            twitch_icon_gen::IconGenResponse,
            twitch_icon_gen::IconResult,
            twitch_emote_gen::EmoteGenResponse,
            twitch_emote_gen::EmoteResult,
            honeypot_db::HoneypotHit,
        )
    ),
    tags(
        (name = "Timer", description = "Kitchen timer API endpoints"),
        (name = "Converter", description = "Media conversion API endpoints"),
        (name = "Twitch", description = "Twitch sub badge icon pack generator"),
        (name = "Fun", description = "its fun lol")
    ),
    info(
        title = "drakonix.systems Services API",
        version = "0.1.0",
        description = "API documentation for blog services including timers and media conversion",
    )
)]
struct ApiDoc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Initialize tracing
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "rust_blog=debug,tower_http=debug,axum=trace".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    tracing::info!("Starting application initialization...");

    // Initialize template engine
    tracing::info!("Loading templates from templates/**/*.html");
    let mut tera = match tera::Tera::new("templates/**/*.html") {
        Ok(t) => {
            tracing::info!(
                "Successfully loaded {} templates",
                t.get_template_names().count()
            );
            t
        }
        Err(e) => {
            tracing::error!("Failed to load templates: {}", e);
            return Err(e.into());
        }
    };

    // Register custom date filter
    tera.register_filter(
        "date",
        |value: &tera::Value, args: &std::collections::HashMap<String, tera::Value>| {
            use chrono::{DateTime, Utc};

            // Parse the date string
            let date_str = value
                .as_str()
                .ok_or_else(|| tera::Error::msg("Date value must be a string"))?;
            let dt = DateTime::parse_from_rfc3339(date_str)
                .map_err(|e| tera::Error::msg(format!("Invalid date format: {}", e)))?
                .with_timezone(&Utc);

            // Get format argument
            let format = args
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("%Y-%m-%d");

            Ok(tera::to_value(dt.format(format).to_string())?)
        },
    );

    let timer_manager = timer::TimerManager::new();
    let converter_manager = converter::ConverterManager::new()
        .map_err(|e| anyhow::anyhow!("Failed to initialize converter: {}", e))?;
    let twitch_icon_gen_manager = twitch_icon_gen::TwitchIconGenManager::new()
        .map_err(|e| anyhow::anyhow!("Failed to initialize twitch icon gen: {}", e))?;
    let twitch_emote_gen_manager = twitch_emote_gen::TwitchEmoteGenManager::new()
        .map_err(|e| anyhow::anyhow!("Failed to initialize twitch emote gen: {}", e))?;

    let dogbox_lite_manager = dogbox_lite::DogboxLiteManager::new()
        .map_err(|e| anyhow::anyhow!("Failed to initialize dogbox-lite: {}", e))?;

    let doggypastebin_manager = doggypastebin::DoggyPastebinManager::new()
        .map_err(|e| anyhow::anyhow!("Failed to initialize doggypastebin: {}", e))?;

    let aa_search_manager = aa_search::AaSearchManager::new("aa-pages")
        .map_err(|e| anyhow::anyhow!("Failed to build AA search index: {}", e))?;

    let saa_search_manager = saa_search::SaaSearchManager::new("saa-pages")
        .map_err(|e| anyhow::anyhow!("Failed to build SAA search index: {}", e))?;

    let markov_generator = markov::MarkovGenerator::new();

    let db_path = std::env::var("HONEYPOT_DB_PATH").unwrap_or_else(|_| "honeypot.db".to_string());
    let honeypot_db = honeypot_db::HoneypotDb::new(&db_path)
        .map_err(|e| anyhow::anyhow!("Failed to open honeypot DB: {}", e))?;

    let http_client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|e| anyhow::anyhow!("Failed to build HTTP client: {}", e))?;

    let country_cache = std::sync::Arc::new(
        tokio::sync::RwLock::new(std::collections::HashMap::<String, String>::new()),
    );
    let org_cache = std::sync::Arc::new(
        tokio::sync::RwLock::new(std::collections::HashMap::<String, String>::new()),
    );

    let state = std::sync::Arc::new(AppState {
        tera,
        timer_manager,
        converter_manager,
        twitch_icon_gen_manager,
        twitch_emote_gen_manager,
        dogbox_lite_manager,
        doggypastebin_manager,
        aa_search_manager,
        saa_search_manager,
        markov_generator,
        honeypot_db,
        http_client,
        country_cache,
        org_cache,
        mc_status_cache: mc_status::McStatusCache::new(),
        heavy_jobs: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_HEAVY_JOBS)),
        honeypot_streams: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_HONEYPOT_STREAMS)),
    });

    let limiter = |name, max, secs| rate_limit::RateLimiter::new(name, max, Duration::from_secs(secs));
    let limited = |router: Router<Arc<AppState>>, limiter: rate_limit::RateLimiter| {
        router.route_layer(middleware::from_fn_with_state(limiter, rate_limit::rate_limit))
    };

    // Uploads, media jobs and content creation: expensive, so a tight per-IP budget.
    let write_routes = Router::new()
        .route(
            "/api/convert/mp4-to-mp3",
            post(handlers::convert_mp4_to_mp3).layer(DefaultBodyLimit::max(100 * 1024 * 1024)), // 100MB limit
        )
        .route(
            "/api/twitch-icons/generate",
            post(handlers::generate_twitch_icons).layer(DefaultBodyLimit::max(500 * 1024 * 1024)), // 500MB limit
        )
        .route(
            "/api/twitch-emotes/generate",
            post(handlers::generate_twitch_emotes).layer(DefaultBodyLimit::max(50 * 1024 * 1024)), // 50MB limit
        )
        // Dogbox Lite - temp file sharing (5GB, 24 hour TTL)
        .route(
            "/api/dogbox-lite/upload",
            post(handlers::dogbox_lite_upload)
                .layer(DefaultBodyLimit::max(5 * 1024 * 1024 * 1024)), // 5GB limit
        )
        .route(
            "/api/doggypastebin/create",
            post(handlers::doggypastebin_create),
        );

    // JSON APIs and downloads used by the service pages.
    let api_routes = Router::new()
        .route("/search.json", get(handlers::search_index))
        .route("/api/timer/start", post(handlers::start_timer))
        .route("/api/timer/:timer_id/cancel", post(handlers::cancel_timer))
        .route("/api/timer/:timer_id/status", get(handlers::timer_status))
        .route("/api/mc-status", get(handlers::mc_status_api))
        .route("/api/aa/search", get(handlers::aa_search_query))
        .route("/api/aa/page", get(handlers::aa_get_page))
        .route("/api/aa/similar", get(handlers::aa_similar_words))
        .route("/api/saa/search", get(handlers::saa_search_query))
        .route("/api/saa/page", get(handlers::saa_get_page))
        .route("/api/saa/similar", get(handlers::saa_similar_words))
        .route(
            "/api/convert/download/:file_id",
            get(handlers::download_converted_file),
        )
        .route(
            "/api/twitch-icons/download/:job_id",
            get(handlers::download_twitch_icon_pack),
        )
        .route(
            "/api/twitch-emotes/download/:job_id",
            get(handlers::download_twitch_emote_pack),
        )
        .route(
            "/api/dogbox-lite/download/:guid",
            get(handlers::dogbox_lite_download),
        )
        .route(
            "/api/doggypastebin/raw/:id",
            get(handlers::doggypastebin_raw),
        );

    // Honeypot endpoint - slow markov babble to trap scrapers
    let honeypot_routes = Router::new().route(
        "/api/markov-babble/:slug/gen",
        get(handlers::markov_babble_honeypot),
    );

    // Honeypot dashboard + JSON API (large responses)
    let honeypot_dashboard_routes = Router::new()
        .route(
            "/services/honeypot-dummies",
            get(handlers::honeypot_dummies_dashboard),
        )
        .route(
            "/services/honeypot-dummies-map-timeline",
            get(handlers::honeypot_map_timeline_dashboard),
        )
        .route("/api/honeypot/hits",   get(handlers::honeypot_hits_api))
        .route("/api/honeypot/config", get(handlers::honeypot_config_api));

    // Build the application router
    let app = Router::new()
        .route("/favicon.ico", get(favicon::favicon_ico))
        .route("/", get(handlers::index))
        .route("/blog", get(handlers::blog))
        .route("/posts", get(handlers::posts_list))
        .route("/posts/:slug", get(handlers::post_detail))
        .route("/pages/:slug", get(handlers::page_detail))
        .route("/tags/:tag", get(handlers::tag_detail))
        .route("/rss.xml", get(handlers::rss_feed))
        .route("/robots.txt", get(handlers::robots_txt))
        // Services index
        .route("/services", get(handlers::services_index))
        .route("/animal-shelter-services", get(handlers::animal_shelter_services_index))
        .route("/services/egg-timer", get(handlers::egg_timer_page))
        .route("/services/death-timer", get(handlers::death_timer_page))
        .route("/services/loan-calculator", get(handlers::loan_calculator_page))
        .route("/services/solar-payoff", get(handlers::solar_payoff_page))
        .route("/services/linked-list-learning", get(handlers::linked_list_learning_page))
        .route("/services/bifurcation-diagram-viewer", get(handlers::bifurcation_diagram_viewer_page))
        .route("/services/riemann-zeta-zeros", get(handlers::riemann_zeta_zeros_page))
        // Mandelbrot bulb atlas: standalone page with its own styling, served as-is
        .route_service(
            "/services/mandelbrot-bulb-atlas",
            ServeFile::new("static/mandelbrot-bulb-atlas.html"),
        )
        .route("/services/exif-scrubber", get(handlers::exif_scrubber_page))
        .route("/services/minecraft-servers", get(handlers::minecraft_servers_page))
        .route("/aa", get(handlers::aa_search_page))
        .route("/saa", get(handlers::saa_search_page))
        .route(
            "/services/ffmpeg-mp4-to-mp3",
            get(handlers::ffmpeg_converter_page),
        )
        // Redirect old sub-badge URL to generic endpoint
        .route(
            "/services/twitch-sub-icon-gen",
            get(|| async { Redirect::permanent("/services/twitch-icon-gen-generic") }),
        )
        .route(
            "/services/twitch-icon-gen-generic",
            get(handlers::twitch_icon_gen_page),
        )
        .route(
            "/services/twitch-emoji-gen",
            get(handlers::twitch_emote_gen_page),
        )
        .route("/services/dogbox-lite", get(handlers::dogbox_lite_page))
        // Doggypastebin - simple pastebin clone (30 day TTL)
        .route("/services/doggypastebin", get(handlers::doggypastebin_page))
        .route(
            "/services/doggypastebin/browse",
            get(handlers::doggypastebin_browse),
        )
        .route(
            "/services/doggypastebin/:id",
            get(handlers::doggypastebin_view),
        )
        .merge(limited(write_routes, limiter("write", 20, 600)))
        .merge(limited(api_routes, limiter("api", 120, 60)))
        .merge(limited(honeypot_routes, limiter("honeypot", 30, 60)))
        .merge(limited(honeypot_dashboard_routes, limiter("honeypot-dashboard", 20, 60)))
        // Swagger UI for API documentation
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        // Serve static files (CSS, JS, images)
        .nest_service("/static", ServeDir::new("static"))
        .fallback(handlers::catch_all_honeypot)
        // Site-wide per-IP ceiling, applied to everything including the fallback.
        .layer(middleware::from_fn_with_state(
            limiter("global", 300, 60),
            rate_limit::rate_limit,
        ))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    // Determine port from environment or default to 8080
    let port = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);

    let addr = SocketAddr::from(([0, 0, 0, 0], port));

    tracing::info!("Starting server on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;

    Ok(())
}

pub type CountryCache = std::sync::Arc<tokio::sync::RwLock<std::collections::HashMap<String, String>>>;
pub type OrgCache     = std::sync::Arc<tokio::sync::RwLock<std::collections::HashMap<String, String>>>;

#[derive(Clone)]
pub struct AppState {
    pub tera: tera::Tera,
    pub timer_manager: timer::TimerManager,
    pub converter_manager: converter::ConverterManager,
    pub twitch_icon_gen_manager: twitch_icon_gen::TwitchIconGenManager,
    pub twitch_emote_gen_manager: twitch_emote_gen::TwitchEmoteGenManager,
    pub dogbox_lite_manager: dogbox_lite::DogboxLiteManager,
    pub doggypastebin_manager: doggypastebin::DoggyPastebinManager,
    pub aa_search_manager: aa_search::AaSearchManager,
    pub saa_search_manager: saa_search::SaaSearchManager,
    pub markov_generator: markov::MarkovGenerator,
    pub honeypot_db: honeypot_db::HoneypotDb,
    pub http_client: reqwest::Client,
    pub country_cache: CountryCache,
    pub org_cache: OrgCache,
    pub mc_status_cache: mc_status::McStatusCache,
    /// Caps concurrent ffmpeg / ImageMagick jobs site-wide.
    pub heavy_jobs: Arc<tokio::sync::Semaphore>,
    /// Caps concurrent slow-streaming honeypot responses site-wide.
    pub honeypot_streams: Arc<tokio::sync::Semaphore>,
}

const MAX_CONCURRENT_HEAVY_JOBS: usize = 4;
const MAX_CONCURRENT_HONEYPOT_STREAMS: usize = 256;
