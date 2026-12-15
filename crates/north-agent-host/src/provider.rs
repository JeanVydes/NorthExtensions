//! One explicitly configured `SubQ` binding for the real provider checkpoint.
use norte::{
    GenerationCapabilities, GenerationSupport, Modality, ModelId, ProviderId, StreamingGranularity,
    SupportedParam, ToolKind,
    http::{AuthScheme, Endpoint, HttpClient, ServiceBinding, TransportPolicy, VendorProfile},
    openai::{OpenAiResponses, WIRE_RESPONSES},
};
use sha2::{Digest, Sha256};
use std::{error::Error, sync::Arc};
use url::Url;

const URL: &str = "https://api.subq.ai/v1";
const MODEL: &str = "subq-savant-1.4";

pub(super) fn binding_fingerprint() -> [u8; 32] {
    Sha256::digest(b"north-agent-host/subq/https://api.subq.ai/v1/responses/subq-savant-1.4/v1")
        .into()
}

pub(super) fn open(key: String) -> Result<OpenAiResponses, Box<dyn Error>> {
    if key.is_empty() || key.len() > 8192 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("invalid provider credential".into());
    }
    let provider = ProviderId::new("subq")?;
    let url = Url::parse(URL)?;
    let host = VendorProfile::builder()
        .provider(provider)
        .wire(WIRE_RESPONSES)
        .base_url(url)
        .endpoint(Endpoint::Responses, "responses")
        .auth(AuthScheme::bearer(key))
        .build()
        .map_err(|_| "Norte rejected the SubQ vendor profile")?;
    let transport = HttpClient::with_policy(TransportPolicy::without_retries())
        .map_err(|_| "Norte rejected the HTTP transport")?;
    let model = ModelId::new(MODEL)?;
    let binding = ServiceBinding::builder(host)
        .transport(Arc::new(transport))
        .build()
        .and_then(|service| service.bind_model(model))
        .map_err(|_| "Norte rejected the model binding")?;
    let capabilities = GenerationCapabilities::builder()
        .input(Modality::Text)
        .output(Modality::Text)
        .streaming(StreamingGranularity::Delta)
        .tool_kind(ToolKind::Function)
        .generation(
            GenerationSupport::builder()
                .supported(SupportedParam::MaxOutputTokens)
                .build(),
        )
        .max_output(2048)
        .build()
        .map_err(|_| "Norte rejected the configured capabilities")?;
    OpenAiResponses::new(binding, capabilities)
        .map_err(|_| "Norte rejected the SubQ Responses binding".into())
}
