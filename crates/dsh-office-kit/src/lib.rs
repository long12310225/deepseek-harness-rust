//! Office kit core: the private output store, bounded output reads, the
//! shared conversion queue, and (in later units) the engine seams and provider
//! cache.
//!
//! Ports the host-independent modules of `packages/document/office-kit`.

#![forbid(unsafe_code)]

mod engine;
mod error;
mod output;
mod outputs;
mod poppler;
mod provider;
mod queue;
mod types;

pub use engine::{
    DocumentEngine, EngineConvertRequest, EngineFileResult, EngineImage, EngineImagesRequest,
    EngineImagesResult, EngineRecalculateRequest, EngineRenderRequest, EngineRenderResult,
    KIT_INSTALL_HINT, UnavailableEngine,
};
pub use error::{OFFICE_KIT_ERROR_CODES, OfficeKitError};
pub use output::{read_output, read_pdf, read_png};
pub use outputs::{OutputStore, OutputStoreOptions, Warn};
pub use poppler::{
    PopplerExecutables, PopplerImagesRequest, PopplerTools, locate_poppler, render_pdf,
    resolve_executable,
};
pub use provider::{
    OfficeConversionRequest, OfficeFileResult, OfficeImagesRequest, OfficeImagesResult, OfficeKit,
    OfficeKitConfig, OfficeKitResult, OfficeOutputTarget, OfficePdfRequest,
    OfficeRecalculationRequest, Renderers,
};
pub use queue::ConversionQueue;
pub use types::{
    DocumentRenderer, OfficeConversionFormat, OfficeConverter, OfficeImage, OfficeKitGeneration,
    OfficeKitKey, OfficeKitPriority, OfficeKitSource, OfficeOperation, OfficeOperationOutput,
    OfficeRecalculationFormat, QueueConfig, QueueRequest, QueueResult, SourceRead,
};
