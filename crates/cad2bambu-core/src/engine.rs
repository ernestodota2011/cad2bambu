use crate::{
    ConversionDeliverable, ConvertRequest, CoreError, ModelBuildRequest, ModelValidationReport,
    ToolchainPaths, build_and_validate_script, convert_for_printer,
};
use std::future::Future;

pub trait ConversionEngine: Send + Sync {
    fn build_model(
        &self,
        req: &ModelBuildRequest,
    ) -> impl Future<Output = Result<ModelValidationReport, CoreError>> + Send;

    fn convert(
        &self,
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
    async fn build_model(
        &self,
        req: &ModelBuildRequest,
    ) -> Result<ModelValidationReport, CoreError> {
        build_and_validate_script(&self.toolchain, req).await
    }

    async fn convert(&self, req: &ConvertRequest) -> Result<ConversionDeliverable, CoreError> {
        convert_for_printer(&self.toolchain, req).await
    }
}
