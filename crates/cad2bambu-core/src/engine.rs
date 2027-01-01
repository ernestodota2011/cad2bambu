use crate::{
    ConversionDeliverable, ConvertRequest, CoreError, InspectedPart, JobLease, LogoReport,
    LogoRequest, ModelBuildRequest, ModelValidationReport, PartRequest, ToolchainPaths, cad,
    config, converter, logo, part,
};
use std::future::Future;

/// Los pasos de un trabajo. Dejan lo que producen preparado en `job`; entregarlo le toca a quien
/// llama, con [`JobLease::publish`].
pub trait ConversionEngine: Send + Sync {
    /// No forma parte de ningún trabajo: solo mira el archivo, igual que `inspect_part`.
    fn inspect_logo(
        &self,
        req: &LogoRequest,
    ) -> impl Future<Output = Result<LogoReport, CoreError>> + Send;

    fn inspect_part(
        &self,
        req: &PartRequest,
    ) -> impl Future<Output = Result<InspectedPart, CoreError>> + Send;

    fn build_model(
        &self,
        job: &mut JobLease,
        req: &ModelBuildRequest,
    ) -> impl Future<Output = Result<ModelValidationReport, CoreError>> + Send;

    fn convert(
        &self,
        job: &mut JobLease,
        req: &ConvertRequest,
    ) -> impl Future<Output = Result<ConversionDeliverable, CoreError>> + Send;
}

#[derive(Debug, Clone)]
pub struct LocalConversionEngine {
    toolchain: ToolchainPaths,
}

impl LocalConversionEngine {
    pub fn new(toolchain: ToolchainPaths) -> Self {
        Self { toolchain }
    }

    pub fn discover() -> Result<Self, CoreError> {
        ToolchainPaths::discover().map(Self::new)
    }

    pub fn toolchain(&self) -> &ToolchainPaths {
        &self.toolchain
    }
}

impl ConversionEngine for LocalConversionEngine {
    async fn inspect_logo(&self, req: &LogoRequest) -> Result<LogoReport, CoreError> {
        logo::inspect_logo(&self.toolchain, req).await
    }

    async fn inspect_part(&self, req: &PartRequest) -> Result<InspectedPart, CoreError> {
        part::inspect_part(&self.toolchain, req).await
    }

    async fn build_model(
        &self,
        job: &mut JobLease,
        req: &ModelBuildRequest,
    ) -> Result<ModelValidationReport, CoreError> {
        cad::build_in_job(&self.toolchain, job, req).await
    }

    async fn convert(
        &self,
        job: &mut JobLease,
        req: &ConvertRequest,
    ) -> Result<ConversionDeliverable, CoreError> {
        let config = config::config_path();
        converter::convert_in_job(&self.toolchain, job, req, config.as_deref()).await
    }
}
