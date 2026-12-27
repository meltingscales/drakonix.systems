set shell := ["bash", "-c"]
set windows-shell := ["cmd.exe", "/c"]

# List available recipes
help:
    @just --list

# Build the project in release mode
build:
    cargo build --release

# Run all tests
test:
    cargo test

# Run the web server locally (dev mode with hot reload)
# Streams markov babble 10x faster for development
run port="3000":
    MARKOV_STREAM_SPEED_MULTIPLIER=10.0 PORT={{port}} cargo run --bin rust-blog

# Run the web server in release mode (faster)
run-release port="3000":
    PORT={{port}} cargo run --release --bin rust-blog

# Format Rust code
fmt:
    cargo fmt

# Run clippy linter
lint:
    cargo clippy -- -D warnings

# Show version info that will be embedded in the build
version-info:
    @echo "Git Commit:  $(git rev-parse --short HEAD)"
    @echo "Git Branch:  $(git rev-parse --abbrev-ref HEAD)"
    @echo "Build Date:  $(date -u +%Y-%m-%dT%H:%M:%SZ)"

# Clean up generated files and build artifacts
clean:
    cargo clean

# Clear cargo cache (frees disk space, keeps target/ intact)
clean-cache:
    #!/usr/bin/env bash
    echo "Clearing cargo cache..."
    rm -rf ~/.cargo/registry/src ~/.cargo/registry/index ~/.cargo/git/db
    echo "Cache cleared. Previous builds in target/ preserved."

# Security Scanning
# =================

# Run Trivy security scan on the Docker image
trivy-scan:
    #!/usr/bin/env bash
    echo "Building Docker image for scanning..."
    docker build --network=host -t rust-blog:scan .
    echo ""
    echo "Running Trivy vulnerability scan..."
    trivy image --severity HIGH,CRITICAL rust-blog:scan

# Run Trivy scan with all severity levels
trivy-scan-all:
    #!/usr/bin/env bash
    echo "Building Docker image for scanning..."
    docker build --network=host -t rust-blog:scan .
    echo ""
    echo "Running Trivy vulnerability scan (all severities)..."
    trivy image rust-blog:scan

# Run Trivy scan and save report to file
trivy-scan-report:
    #!/usr/bin/env bash
    echo "Building Docker image for scanning..."
    docker build --network=host -t rust-blog:scan .
    echo ""
    echo "Running Trivy vulnerability scan and saving report..."
    trivy image --severity HIGH,CRITICAL --format json --output trivy-report.json rust-blog:scan
    trivy image --severity HIGH,CRITICAL --format table --output trivy-report.txt rust-blog:scan
    echo "Reports saved to trivy-report.json and trivy-report.txt"

# Docker operations
# ================

# Build Docker image
docker-build:
    docker build --network=host -t rust-blog:latest .

# Build Docker image with a specific tag
docker-build-tag tag:
    docker build --network=host -t rust-blog:{{tag}} .

# Run Docker container locally
docker-run port="8080":
    docker run -p {{port}}:8080 -v $(pwd)/content:/app/content rust-blog:latest

# Stop all running containers for this project
docker-stop:
    docker ps -q --filter ancestor=rust-blog:latest | xargs -r docker stop

# Remove Docker image
docker-clean:
    docker rmi rust-blog:latest

# GCP Deployment
# ==============

# Set these variables for your GCP project
GCP_PROJECT := env_var_or_default("GCP_PROJECT", "personal-site-meltingscales")
GCP_REGION := env_var_or_default("GCP_REGION", "us-central1")
SERVICE_NAME := "rust-blog"
DOMAIN_NAME := env_var_or_default("DOMAIN_NAME", "blog.example.com")

# Build and push Docker image to Google Container Registry
gcp-push:
    docker build --network=host -t gcr.io/{{GCP_PROJECT}}/{{SERVICE_NAME}}:latest .
    docker push gcr.io/{{GCP_PROJECT}}/{{SERVICE_NAME}}:latest

# Build and push Docker image with a specific tag
gcp-push-tag tag:
    docker build --network=host -t gcr.io/{{GCP_PROJECT}}/{{SERVICE_NAME}}:{{tag}} .
    docker push gcr.io/{{GCP_PROJECT}}/{{SERVICE_NAME}}:{{tag}}

# Deploy to Google Cloud Run
gcp-deploy:
    gcloud run deploy {{SERVICE_NAME}} \
        --image gcr.io/{{GCP_PROJECT}}/{{SERVICE_NAME}}:latest \
        --platform managed \
        --region {{GCP_REGION}} \
        --allow-unauthenticated \
        --port 8080 \
        --memory 512Mi \
        --cpu 1 \
        --project {{GCP_PROJECT}}

# Deploy a specific tagged version to Cloud Run
gcp-deploy-tag tag:
    gcloud run deploy {{SERVICE_NAME}} \
        --image gcr.io/{{GCP_PROJECT}}/{{SERVICE_NAME}}:{{tag}} \
        --platform managed \
        --region {{GCP_REGION}} \
        --allow-unauthenticated \
        --port 8080 \
        --memory 512Mi \
        --cpu 1 \
        --project {{GCP_PROJECT}}

# Build, push, and deploy to GCP in one command
gcp-deploy-all:
    just gcp-push
    just gcp-deploy

# View Cloud Run service logs
gcp-logs:
    gcloud run services logs read {{SERVICE_NAME}} --region {{GCP_REGION}} --project {{GCP_PROJECT}}

# Get Cloud Run service URL
gcp-url:
    gcloud run services describe {{SERVICE_NAME}} --region {{GCP_REGION}} --project {{GCP_PROJECT}} --format 'value(status.url)'

# Domain Management
# =================

# Map a custom domain to the Cloud Run service
gcp-domain-map domain=DOMAIN_NAME:
    gcloud run domain-mappings create \
        --service {{SERVICE_NAME}} \
        --domain {{domain}} \
        --region {{GCP_REGION}} \
        --project {{GCP_PROJECT}}

# List all domain mappings
gcp-domain-list:
    gcloud beta run domain-mappings list --region {{GCP_REGION}} --project {{GCP_PROJECT}}

# Get DNS records needed for domain verification
gcp-domain-records domain=DOMAIN_NAME:
    gcloud run domain-mappings describe {{domain}} --region {{GCP_REGION}} --project {{GCP_PROJECT}}

# Delete a domain mapping
gcp-domain-delete domain=DOMAIN_NAME:
    gcloud run domain-mappings delete {{domain}} --region {{GCP_REGION}} --project {{GCP_PROJECT}}

# Set up drakonix.systems domain
gcp-setup-drakonix:
    gcloud beta run domain-mappings create \
        --service {{SERVICE_NAME}} \
        --domain drakonix.systems \
        --region {{GCP_REGION}} \
        --platform managed \
        --project {{GCP_PROJECT}}

# Set up www.drakonix.systems subdomain
gcp-setup-drakonix-www:
    gcloud beta run domain-mappings create \
        --service {{SERVICE_NAME}} \
        --domain www.drakonix.systems \
        --region {{GCP_REGION}} \
        --platform managed \
        --project {{GCP_PROJECT}}

# VM Maintenance
# ==============

# Create and enable a 4GB swapfile (helps with Rust release builds OOMing)
# Run with sudo
swapon-4gb:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ $EUID -ne 0 ]]; then
        echo "Error: This recipe must be run as root (use sudo)."
        exit 1
    fi
    if swapon --show | grep -q /swapfile; then
        echo "Swapfile already active."
        swapon --show
        exit 0
    fi
    fallocate -l 4G /swapfile
    chmod 600 /swapfile
    mkswap /swapfile
    swapon /swapfile
    if ! grep -q '/swapfile' /etc/fstab; then
        echo '/swapfile none swap sw 0 0' >> /etc/fstab
        echo "Added /swapfile to /etc/fstab (persistent across reboots)."
    fi
    echo "Done."
    swapon --show

# Systemd Service Setup (for GCP VM)
# ====================================

# Install as systemd service running on port 3000
# Run with sudo
systemd-install:
    #!/usr/bin/env bash
    set -euo pipefail

    if [[ $EUID -ne 0 ]]; then
        echo "Error: This recipe must be run as root (use sudo)."
        exit 1
    fi

    # Use current directory as REPO_DIR (user should run from repo root)
    REPO_DIR="$(pwd)"
    SERVICE_NAME="drakonix-systems"
    PORT="${PORT:-3000}"
    USER="${SUDO_USER:-root}"

    echo "Installing systemd service: ${SERVICE_NAME}"

    # Build release binary first (skip if already built)
    if [[ ! -f "${REPO_DIR}/target/release/rust-blog" ]]; then
        echo "Building release binary..."
        (cd "${REPO_DIR}" && cargo build --release)
    else
        echo "Binary already exists, skipping build."
    fi

    # Copy and template service file
    sed -e "s|USER_PLACEHOLDER|${USER}|g" \
        -e "s|REPO_DIR_PLACEHOLDER|${REPO_DIR}|g" \
        "${REPO_DIR}/systemd/${SERVICE_NAME}.service" \
        > /etc/systemd/system/${SERVICE_NAME}.service

    # Reload systemd and enable service
    systemctl daemon-reload
    systemctl enable ${SERVICE_NAME}
    systemctl restart ${SERVICE_NAME}

    echo "Service installed and started!"
    echo ""
    echo "Commands:"
    echo "  sudo systemctl status ${SERVICE_NAME}"
    echo "  sudo systemctl restart ${SERVICE_NAME}"
    echo "  sudo journalctl -u ${SERVICE_NAME} -f"

# Uninstall systemd service
# Run with sudo
systemd-uninstall:
    #!/usr/bin/env bash
    SERVICE_NAME="drakonix-systems"

    if [[ $EUID -ne 0 ]]; then
        echo "Error: This recipe must be run as root (use sudo)."
        exit 1
    fi

    echo "Stopping and disabling ${SERVICE_NAME}..."
    systemctl stop ${SERVICE_NAME} 2>/dev/null || true
    systemctl disable ${SERVICE_NAME} 2>/dev/null || true
    rm -f /etc/systemd/system/${SERVICE_NAME}.service
    systemctl daemon-reload
    echo "Service uninstalled."

# Show service status
systemd-status:
    #!/usr/bin/env bash
    SERVICE_NAME="${SERVICE_NAME:-drakonix-systems}"
    systemctl status ${SERVICE_NAME}

# View service logs
systemd-logs:
    #!/usr/bin/env bash
    SERVICE_NAME="${SERVICE_NAME:-drakonix-systems}"
    journalctl -u ${SERVICE_NAME} -f

# Reload templates + content without recompiling (just restarts the service)
# Tera loads templates from disk at startup, so a restart is all that's needed.
reload:
    #!/usr/bin/env bash
    SERVICE_NAME="${SERVICE_NAME:-drakonix-systems}"
    systemctl restart ${SERVICE_NAME}
    systemctl status ${SERVICE_NAME}

# Pull, rebuild and restart (run on the VM, from the repo root)
deploy:
    git pull --ff-only
    cargo build --release
    sudo systemctl restart drakonix-systems
    just healthcheck

# Deploy from your own machine: runs `just deploy` on the VM over SSH
deploy-remote:
    ssh -t drakonix.systems 'cd ~/Git/drakonix.systems && bash -lc "just deploy"'

# Wait up to 15s for the service to answer on port 3000 (restart returns before it binds the port)
healthcheck:
    #!/usr/bin/env bash
    for i in $(seq 1 30); do
        if curl -fsS -o /dev/null http://127.0.0.1:3000/ 2>/dev/null; then
            echo "healthy after $((i * 500))ms"
            exit 0
        fi
        sleep 0.5
    done
    echo "service did not become healthy within 15s; recent logs:" >&2
    journalctl -u drakonix-systems -n 30 --no-pager >&2
    exit 1

# Restart the service
systemd-restart:
    #!/usr/bin/env bash
    SERVICE_NAME="${SERVICE_NAME:-drakonix-systems}"
    systemctl restart ${SERVICE_NAME}
    systemctl status ${SERVICE_NAME}

# Nginx Config Management
# =======================

# Renew TLS certs if expiring soon (or force-renew if already expired).
# Wildcard certs require a manual DNS TXT challenge -- you'll be prompted.
# Run with sudo.
cert-renew:
    sudo bash nginx/setup-nginx.sh --renew

# Install/update nginx config and reload nginx (requires sudo)
nginx-install:
    sudo cp nginx/drakonix.systems.conf /etc/nginx/conf.d/drakonix.systems.conf
    sudo nginx -t
    sudo systemctl reload nginx

# Vikunja (carejira.drakonix.systems, Docker Compose, port 3009)
# ==============================================================

# One-time setup: create data dirs (owned by container uid 1000) and generate .env with a JWT secret
vikunja-init:
    #!/usr/bin/env bash
    set -euo pipefail
    cd vikunja
    mkdir -p data/files data/db
    sudo chown -R 1000:1000 data
    if [[ -f .env ]]; then
        echo "vikunja/.env already exists, leaving it alone."
    else
        umask 077
        echo "VIKUNJA_SERVICE_JWTSECRET=$(openssl rand -hex 32)" > .env
        echo "Generated vikunja/.env"
    fi

# Start (or recreate) Vikunja
vikunja-up:
    cd vikunja && docker compose up -d

# Stop Vikunja
vikunja-down:
    cd vikunja && docker compose down

# Tail Vikunja logs
vikunja-logs:
    cd vikunja && docker compose logs -f vikunja

# Create a Vikunja user (registration is disabled); prompts for password
vikunja-user-create username email:
    cd vikunja && docker compose exec vikunja /app/vikunja/vikunja user create -u {{username}} -e {{email}}

# Back up db + attachments + .env to vikunja/backups/ (briefly stops the container for a consistent sqlite copy)
vikunja-backup:
    #!/usr/bin/env bash
    set -euo pipefail
    cd vikunja
    mkdir -p backups
    OUT="backups/vikunja-$(date +%F-%H%M%S).tgz"
    docker compose stop vikunja
    trap 'docker compose start vikunja' EXIT
    sudo tar czf "${OUT}" data .env
    sudo chown "$(id -u):$(id -g)" "${OUT}"
    echo "Backup written to vikunja/${OUT}"

# Back up, then pull the latest image and recreate (migrations run on start)
vikunja-upgrade: vikunja-backup
    cd vikunja && docker compose pull && docker compose up -d

# Nginx Access Logs
# =================

# Tail all vhost access logs live
nginx-logs:
    sudo tail -f /var/log/nginx/*drakonix.systems.access.log

# Tail access logs for a specific vhost (e.g. just nginx-logs-vhost meowderall.drakonix.systems)
nginx-logs-vhost vhost:
    sudo tail -f /var/log/nginx/{{vhost}}.access.log

# Development helpers
# ===================

# Watch for changes and rebuild (requires cargo-watch)
watch:
    cargo watch -x run

# Monitor honeypot streams in real-time with TUI (requires local server running)
monitor-honeypot:
    cargo run --bin honeypot_monitor

# Create a new blog post
new-post title:
    python scripts/new_post.py "{{title}}"

# Create a new page
new-page title:
    python scripts/new_page.py "{{title}}"
