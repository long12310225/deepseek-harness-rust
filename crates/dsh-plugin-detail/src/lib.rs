//! Read-only file sources for plugin detail documents: a local package directory
//! and published npm versions on public file CDNs.
//!
//! Ports the pure and filesystem parts of `packages/util/plugin-detail/src/files.ts`.
//! The HTTP transport is a [`DetailFetcher`] seam; the document renderer and
//! Remote registration are later units.

#![forbid(unsafe_code)]

mod document;
mod files;
mod http;
mod repository;

pub use document::{
    DetailImage, DetailImageOutcome, DetailImageResponse, PackageDocument, PackageDocumentOrigin,
    ResolvedImage, detail_failure_status, detail_image, detail_image_response, detail_path,
    language_chain, markdown_of, read_package_document,
};
pub use files::{
    DetailFailure, DetailFailureReason, DetailFetchError, DetailFetcher, DetailFiles, FoundFile,
    NpmFileSource, NpmFiles, README_NAMES, default_npm_sources, encode_path, join_path,
    local_files, npm_file_source_order, npm_files, readme_by_name, readme_name,
};
pub use http::HttpDetailFetcher;
pub use repository::{
    RepositoryCache, RepositoryFileOptions, RepositoryFiles, RepositoryRef, repository_files,
};

#[cfg(test)]
mod tests;
