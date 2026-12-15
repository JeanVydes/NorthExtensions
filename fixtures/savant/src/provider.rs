//! One explicitly configured `SubQ` binding for the real provider checkpoint.
use norte::{
    GenerationCapabilities, GenerationSupport, Modality, Model, ModelId, ProviderId,
    StreamingGranularity, SupportedParam, ToolKind, WireFamily,
    http::{AuthScheme, Endpoint, HttpClient, ServiceBinding, TransportPolicy, VendorProfile},
    openai::{OpenAiContinuity, OpenAiResponses, WIRE_RESPONSES},
};
use sha2::{Digest, Sha256};
use std::{error::Error, sync::Arc};
use url::Url;

const PROVIDER: &str = "subq";
const ROUTE: &str = "responses";
const URL: &str = "https://api.subq.ai/v1";
const MODEL: &str = "subq-savant-1.4";

pub(super) fn binding_fingerprint() -> [u8; 32] {
    let mut hash = Sha256::new();
    for field in [
        b"north-agent-host/deployment/no-retries/v1".as_slice(),
        PROVIDER.as_bytes(),
        WIRE_RESPONSES.as_bytes(),
        URL.as_bytes(),
        ROUTE.as_bytes(),
        MODEL.as_bytes(),
    ] {
        hash.update((field.len() as u128).to_be_bytes());
        hash.update(field);
    }
    hash.finalize().into()
}

pub(super) fn open(key: String) -> Result<OpenAiResponses, Box<dyn Error>> {
    if key.is_empty() || key.len() > 8192 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("invalid provider credential".into());
    }
    let provider = ProviderId::new(PROVIDER)?;
    let url = Url::parse(URL)?;
    let host = VendorProfile::builder()
        .provider(provider)
        .wire(WIRE_RESPONSES)
        .base_url(url)
        .endpoint(Endpoint::Responses, ROUTE)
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

pub(super) fn continuity(model: &OpenAiResponses) -> norte::Result<OpenAiContinuity> {
    // This fixed fixture profile uses no wire quirks.
    Ok(OpenAiContinuity::new(
        WireFamily::new(WIRE_RESPONSES)?,
        model.reference().clone(),
    ))
}
