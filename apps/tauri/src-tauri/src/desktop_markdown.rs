use nia_doc::{MessageRole, MessageStatus};
use nia_markdown::{Block, BlockTree, IncrementalParser, InlineRun, parser::TableAlign};
use serde::Serialize;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MarkdownBlock {
    Paragraph {
        runs: Vec<Run>,
    },
    Heading {
        level: u8,
        runs: Vec<Run>,
    },
    Code {
        language: Option<String>,
        code: String,
    },
    Quote {
        children: Vec<Self>,
    },
    List {
        start: Option<u64>,
        items: Vec<Vec<Self>>,
    },
    Table {
        header: Vec<Vec<Run>>,
        rows: Vec<Vec<Vec<Run>>>,
        align: Vec<&'static str>,
    },
    Math {
        tex: String,
    },
    Rule,
}

#[derive(Serialize)]
pub struct Run {
    text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    italic: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    code: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    strikethrough: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    math: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<bool>,
}

fn runs(source: &[InlineRun]) -> Vec<Run> {
    source
        .iter()
        .map(|run| Run {
            text: run
                .style
                .image
                .as_ref()
                .map_or(&run.text, |image| &image.alt)
                .clone(),
            bold: run.style.bold,
            italic: run.style.italic,
            code: run.style.code,
            strikethrough: run.style.strikethrough,
            math: run.style.math,
            link: run.style.link.clone(),
            task: run.style.task.as_ref().map(|task| task.checked),
        })
        .collect()
}

impl From<&Block> for MarkdownBlock {
    fn from(block: &Block) -> Self {
        match block {
            Block::Paragraph { runs: words } => Self::Paragraph { runs: runs(words) },
            Block::Heading { level, runs: words } => Self::Heading {
                level: *level,
                runs: runs(words),
            },
            Block::CodeBlock { language, code } => Self::Code {
                language: language.clone(),
                code: code.clone(),
            },
            Block::BlockQuote { children } => Self::Quote {
                children: children.iter().map(Self::from).collect(),
            },
            Block::List {
                ordered_start,
                items,
            } => Self::List {
                start: *ordered_start,
                items: items
                    .iter()
                    .map(|item| item.iter().map(Self::from).collect())
                    .collect(),
            },
            Block::Table {
                header,
                rows,
                align,
            } => Self::Table {
                header: header.iter().map(|cell| runs(cell)).collect(),
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(|cell| runs(cell)).collect())
                    .collect(),
                align: align
                    .iter()
                    .map(|value| match value {
                        TableAlign::Left => "left",
                        TableAlign::Center => "center",
                        TableAlign::Right => "right",
                    })
                    .collect(),
            },
            Block::Math { tex } => Self::Math { tex: tex.clone() },
            Block::Rule => Self::Rule,
        }
    }
}

pub fn parse(
    text: &str,
    role: MessageRole,
    status: Option<MessageStatus>,
    mut parser: Option<IncrementalParser>,
) -> (Vec<MarkdownBlock>, Option<IncrementalParser>) {
    let tree: BlockTree = match (role, status) {
        (MessageRole::User, _) => nia_markdown::parse_message(text),
        (MessageRole::Assistant, Some(MessageStatus::Streaming)) => {
            let stream = parser.get_or_insert_with(IncrementalParser::new);
            stream.set_text(text);
            stream.display_tree()
        }
        _ => match parser.take() {
            Some(mut previous) => {
                previous.set_text(text);
                previous.tree().clone()
            }
            None => nia_markdown::parse_full(text),
        },
    };
    let blocks = tree
        .blocks
        .iter()
        .map(|block| MarkdownBlock::from(&block.block))
        .collect();
    (blocks, parser)
}
