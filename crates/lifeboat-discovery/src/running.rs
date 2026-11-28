//! Matching the model to production containers (read-only).

use lifeboat_core::deployment::{Deployment, RunningContainer};
use lifeboat_core::runtime::{ContainerRuntime, ProjectContainer};

use crate::DiscoveryError;

/// Records, for each service, the container that currently runs it. A running
/// container is preferred over a stopped one.
pub async fn attach_running(
    deployment: &mut Deployment,
    runtime: &dyn ContainerRuntime,
) -> Result<(), DiscoveryError> {
    let containers = runtime.project_containers(&deployment.project).await?;
    apply(deployment, containers);
    Ok(())
}

fn apply(deployment: &mut Deployment, mut containers: Vec<ProjectContainer>) {
    containers.sort_by(|a, b| b.running.cmp(&a.running).then_with(|| a.id.cmp(&b.id)));
    for container in containers {
        if let Some(service) = deployment.services.get_mut(&container.service)
            && service.running.is_none()
        {
            service.running = Some(RunningContainer {
                id: container.id,
                image_id: container.image_id,
                running: container.running,
            });
        }
    }
}
