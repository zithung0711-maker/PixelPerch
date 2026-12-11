//! The AI tab: the well-known assistants, a click away. They open in the
//! user's browser; the app itself sends them nothing.

pub mod chat;
pub mod panel;

use crate::ui::brand::Brand;

pub struct Link {
    pub name: &'static str,
    pub url: &'static str,
    pub brand: Brand,
}

const fn link(name: &'static str, brand: Brand, url: &'static str) -> Link {
    Link { name, url, brand }
}

pub const LINKS: [Link; 14] = [
    link("ChatGPT", Brand::ChatGpt, "https://chatgpt.com/"),
    link("Claude", Brand::Claude, "https://claude.ai/"),
    link("Gemini", Brand::Gemini, "https://gemini.google.com/"),
    link("Perplexity", Brand::Perplexity, "https://www.perplexity.ai/"),
    link("Copilot", Brand::Copilot, "https://copilot.microsoft.com/"),
    link("Grok", Brand::Grok, "https://grok.com/"),
    link("DeepSeek", Brand::DeepSeek, "https://chat.deepseek.com/"),
    link("Meta AI", Brand::MetaAi, "https://www.meta.ai/"),
    link("Mistral", Brand::Mistral, "https://chat.mistral.ai/"),
    link("Qwen", Brand::Qwen, "https://chat.qwen.ai/"),
    link("Kimi", Brand::Kimi, "https://www.kimi.com/"),
    link("NotebookLM", Brand::NotebookLm, "https://notebooklm.google.com/"),
    link("Poe", Brand::Poe, "https://poe.com/"),
    link("HuggingChat", Brand::HuggingFace, "https://huggingface.co/chat/"),
];
