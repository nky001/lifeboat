//! Using Lifeboat as a library: ask whether a deployment can be rehearsed.
//!
//! This only reads. It creates nothing and captures nothing.
//!
//! ```sh
//! cargo run -p lifeboat-engine --example plan -- compose.yaml app=example/app:2.0
//! ```

use std::path::PathBuf;

use lifeboat_adapters::Registry;
use lifeboat_discovery::{ComposeCli, ComposeSource, attach_running, parse_compose_config};
use lifeboat_docker::DockerRuntime;
use lifeboat_engine::build_plan;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let file = PathBuf::from(arguments.next().ok_or("usage: plan FILE SERVICE=IMAGE")?);
    let candidate = arguments.next().ok_or("usage: plan FILE SERVICE=IMAGE")?;
    let (service, image) = candidate.split_once('=').ok_or("expected SERVICE=IMAGE")?;

    // 1. The deployment, as Docker Compose itself resolves it.
    let here = std::env::current_dir()?;
    let source = ComposeSource::resolve(vec![here.join(file)], None, &here)?;
    let resolved = ComposeCli::default().config_json(&source).await?;
    let mut deployment = parse_compose_config(&resolved)?;

    // 2. What is running now.
    let runtime = DockerRuntime::connect().await?;
    attach_running(&mut deployment, &runtime).await?;

    // 3. What a rehearsal would do, and whether it is safe.
    let mut config = lifeboat_config::parse("version = 1")?;
    config
        .candidate
        .images
        .insert(service.to_owned(), image.to_owned());
    let plan = build_plan(
        &runtime,
        deployment,
        config,
        &Registry::builtin()?,
        &|name| std::env::var(name).ok(),
    )
    .await?;

    for issue in &plan.assessment.issues {
        println!("{}: {}", issue.code, issue.message);
    }
    let answer = if plan.assessment.is_rehearsable() {
        "can be rehearsed"
    } else {
        "cannot be rehearsed safely"
    };
    println!("project {} {answer}", plan.project);
    Ok(())
}
