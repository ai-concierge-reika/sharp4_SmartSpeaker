use anyhow::{bail, Context, Result};
use log::info;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;

const HUGGINGFACE_BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

const PROGRESS_INTERVAL_BYTES: u64 = 10 * 1024 * 1024; // 10MB

/// Whisper model information
struct ModelInfo {
    file_name: &'static str,
    size_mb: u32,
    description: &'static str,
}

const MODELS: &[ModelInfo] = &[
    ModelInfo {
        file_name: "ggml-tiny.bin",
        size_mb: 75,
        description: "Smallest & fastest (for testing)",
    },
    ModelInfo {
        file_name: "ggml-base.bin",
        size_mb: 142,
        description: "Lightweight (for low-spec PCs)",
    },
    ModelInfo {
        file_name: "ggml-small.bin",
        size_mb: 466,
        description: "Balanced",
    },
    ModelInfo {
        file_name: "ggml-medium.bin",
        size_mb: 1500,
        description: "High accuracy",
    },
    ModelInfo {
        file_name: "ggml-large-v3-turbo.bin",
        size_mb: 1600,
        description: "* Recommended (high accuracy & fast)",
    },
    ModelInfo {
        file_name: "ggml-large-v3.bin",
        size_mb: 3100,
        description: "Highest accuracy (large size)",
    },
];

/// Check if the file name is a known model
fn is_known_model(file_name: &str) -> bool {
    MODELS.iter().any(|m| m.file_name == file_name)
}

/// Ensure the Whisper model file exists, downloading it if necessary.
/// If the configured model is not found and is a known model, prompts the user
/// to confirm download or select a different model interactively.
pub fn ensure_model_exists(model_path: &str) -> Result<String> {
    let path = Path::new(model_path);
    if path.exists() {
        return Ok(model_path.to_string());
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid model path")?;

    if !is_known_model(file_name) {
        bail!(
            "Model file '{}' not found.\n\
             Cannot auto-download because it is not a known model name.\n\
             Please place it manually or change model_path in settings.toml.",
            model_path
        );
    }

    // Model not found -> interactive selection
    println!();
    println!("========================================");
    println!("  Whisper Model Setup");
    println!("========================================");
    println!();
    println!(
        "Model '{}' specified in settings file was not found.",
        file_name
    );
    println!("Please select a model to download.");
    println!();

    let selected = prompt_model_selection(file_name)?;
    let models_dir = path.parent().unwrap_or(Path::new("models"));
    let dest_path = models_dir.join(selected.file_name);
    let dest_str = dest_path.to_string_lossy().to_string();

    // Selected model already exists (user chose a different model from settings)
    if dest_path.exists() {
        println!("Model '{}' already exists.", selected.file_name);
        return Ok(dest_str);
    }

    let url = format!("{}/{}", HUGGINGFACE_BASE_URL, selected.file_name);
    println!();
    println!(
        "Starting download: {} (~{}MB)",
        selected.file_name, selected.size_mb
    );
    println!("URL: {}", url);
    println!();

    // Create directory
    fs::create_dir_all(models_dir)
        .with_context(|| format!("Failed to create directory: {}", models_dir.display()))?;

    let part_path = format!("{}.part", dest_str);
    if let Err(e) = download_file(&url, &part_path) {
        let _ = fs::remove_file(&part_path);
        return Err(e);
    }

    fs::rename(&part_path, &dest_str)
        .with_context(|| format!("Rename failed: {} -> {}", part_path, dest_str))?;

    println!();
    println!("Download complete: {}", dest_str);
    info!("Model download complete: {}", dest_str);

    Ok(dest_str)
}

/// Interactively prompt user to select a model
fn prompt_model_selection(configured_name: &str) -> Result<&'static ModelInfo> {
    // Default to the model specified in settings
    let default_index = MODELS
        .iter()
        .position(|m| m.file_name == configured_name)
        .unwrap_or(4); // Fall back to large-v3-turbo if not found

    println!("  # | Model Name                  | Size     | Description");
    println!("----+-----------------------------+----------+--------------------");
    for (i, model) in MODELS.iter().enumerate() {
        let marker = if i == default_index { " *" } else { "  " };
        println!(
            "  {} | {:<27} | {:>5}MB  | {}{}",
            i + 1,
            model.file_name,
            model.size_mb,
            model.description,
            marker,
        );
    }
    println!();
    println!("  * = Model configured in settings.toml");
    println!();

    loop {
        print!(
            "Enter a number [1-{}, default={}]: ",
            MODELS.len(),
            default_index + 1,
        );
        io::stdout().flush()?;

        let mut input = String::new();
        let bytes_read = io::stdin()
            .lock()
            .read_line(&mut input)
            .context("Failed to read input")?;

        // EOF (non-interactive environment) -> use default
        if bytes_read == 0 {
            info!("stdin EOF: Selecting default model");
            return Ok(&MODELS[default_index]);
        }

        let input = input.trim();

        // Enter only -> default
        if input.is_empty() {
            return Ok(&MODELS[default_index]);
        }

        match input.parse::<usize>() {
            Ok(n) if n >= 1 && n <= MODELS.len() => {
                return Ok(&MODELS[n - 1]);
            }
            _ => {
                println!("Please enter a number between 1 and {}.", MODELS.len());
            }
        }
    }
}

fn download_file(url: &str, dest: &str) -> Result<()> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()?;

    let mut response = client
        .get(url)
        .send()
        .context("Failed to connect to HuggingFace")?;

    if !response.status().is_success() {
        bail!("Download failed: HTTP {}", response.status());
    }

    let total_size = response.content_length();
    let mut file =
        fs::File::create(dest).with_context(|| format!("Failed to create file: {}", dest))?;

    let mut downloaded: u64 = 0;
    let mut last_progress: u64 = 0;
    let mut buffer = [0u8; 8192];

    loop {
        let bytes_read = response.read(&mut buffer)?;
        if bytes_read == 0 {
            break;
        }
        file.write_all(&buffer[..bytes_read])?;
        downloaded += bytes_read as u64;

        if downloaded - last_progress >= PROGRESS_INTERVAL_BYTES {
            last_progress = downloaded;
            if let Some(total) = total_size {
                let percent = (downloaded as f64 / total as f64) * 100.0;
                print!(
                    "\r  Downloading... {:.0}MB / {:.0}MB ({:.1}%)",
                    downloaded as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0,
                    percent
                );
            } else {
                print!(
                    "\r  Downloading... {:.0}MB",
                    downloaded as f64 / 1_048_576.0
                );
            }
            io::stdout().flush()?;
        }
    }

    file.flush()?;
    println!();
    Ok(())
}
