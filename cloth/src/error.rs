/// What can be wrong with the mesh a cloth is built from.
///
/// `Display` is written out by hand rather than derived with `thiserror`:
/// that derive was the plugin's only third-party dependency, and a plugin
/// with none never invokes cargo, so it builds offline in about a second.
#[derive(Debug, Clone)]
pub enum Error {
    /// The mesh associated to a cloth is missing a vertex attribute
    MissingMeshAttribute(String),
    /// The mesh associated to a cloth has an invalid vertex attribute
    InvalidMeshAttribute {
        /// Invalid attribute id
        attribute: String,
        /// Error message
        message: String,
    },
    /// The mesh associated to a cloth has an invalid vertex position attribute
    UnsupportedVertexPositionAttribute,
    /// The mesh associated to a cloth has no indices
    MissingIndices,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingMeshAttribute(attribute) => {
                write!(f, "Mesh associated to cloth doesn't have `{attribute}` attribute set")
            }
            Self::InvalidMeshAttribute { attribute, message } => write!(
                f,
                "Mesh associated to cloth has invalid `{attribute}` attribute set: {message}"
            ),
            Self::UnsupportedVertexPositionAttribute => {
                f.write_str("Unsupported vertex position attribute, only `Float32x3` is supported")
            }
            Self::MissingIndices => f.write_str("Cloth requires meshes with indexed geometry"),
        }
    }
}

impl std::error::Error for Error {}
