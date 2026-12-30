//! Structure-aware parent/child chunking for financial documents.

use crate::documents::extract::ExtractedPage;

/// One child chunk draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkDraft {
    /// Index of the parent section in [`ChunkedDocument::sections`].
    pub section_index: usize,
    /// Source order within the document.
    pub ordinal: usize,
    /// Heading lineage.
    pub section_path: String,
    /// Plaintext chunk content (without heading prefix).
    pub text: String,
    /// First page in the chunk.
    pub page_start: Option<i32>,
    /// Last page in the chunk.
    pub page_end: Option<i32>,
    /// Character offset start in the extracted text.
    pub char_start: Option<i32>,
    /// Character offset end in the extracted text.
    pub char_end: Option<i32>,
    /// BM25 token length (including heading lineage).
    pub token_count: usize,
}

/// One parent section draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionDraft {
    /// Source order.
    pub ordinal: usize,
    /// Heading lineage.
    pub section_path: String,
    /// Section plaintext.
    pub text: String,
    /// First page.
    pub page_start: Option<i32>,
    /// Last page.
    pub page_end: Option<i32>,
    /// Character offset start.
    pub char_start: Option<i32>,
    /// Character offset end.
    pub char_end: Option<i32>,
    /// Token count (including heading lineage).
    pub token_count: usize,
    /// Child chunks.
    pub chunks: Vec<ChunkDraft>,
}

/// Complete chunked document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChunkedDocument {
    /// Parent sections in order.
    pub sections: Vec<SectionDraft>,
}
impl ChunkedDocument {
    /// All child chunks in source order.
    pub fn chunks(&self) -> Vec<&ChunkDraft> {
        self.sections
            .iter()
            .flat_map(|section| section.chunks.iter())
            .collect()
    }
}

const TARGET_CHARS: usize = 1600;
const HARD_LIMIT_CHARS: usize = 3200;
const OVERLAP_CHARS: usize = 240;

#[derive(Debug, Clone)]
struct Line {
    page: i32,
    text: String,
    start: usize,
    end: usize,
}

fn heading_level(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.len() > 100 {
        return None;
    }
    if trimmed.starts_with('#') {
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        return Some(level.clamp(1, 6));
    }
    let has_alpha = trimmed.chars().any(|c| c.is_alphabetic());
    let no_sentence_end = !trimmed.ends_with(['.', ',', ';']);
    let word_count = trimmed.split_whitespace().count();
    let letters: Vec<char> = trimmed.chars().filter(|c| c.is_alphabetic()).collect();
    let all_upper = !letters.is_empty() && letters.iter().all(|c| c.is_uppercase());
    if has_alpha && no_sentence_end && word_count <= 8 && (all_upper || trimmed.ends_with(':')) {
        Some(2)
    } else {
        None
    }
}

fn heading_text(line: &str) -> String {
    line.trim()
        .trim_start_matches('#')
        .trim()
        .trim_end_matches(':')
        .trim()
        .to_string()
}

fn build_lines(pages: &[ExtractedPage]) -> (String, Vec<Line>) {
    let mut full = String::new();
    let mut lines = Vec::new();
    for page in pages {
        if !full.is_empty() {
            full.push('\n');
        }
        for raw in page.text.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let start = full.len() + (raw.len() - raw.trim_start().len());
            full.push_str(raw);
            let end = full.len();
            full.push('\n');
            lines.push(Line {
                page: page.page as i32,
                text: trimmed.to_string(),
                start,
                end: end.min(full.len()),
            });
        }
    }
    (full, lines)
}

fn split_long_line(line: &Line) -> Vec<Line> {
    if line.text.chars().count() <= HARD_LIMIT_CHARS {
        return vec![line.clone()];
    }
    let mut pieces = Vec::new();
    let mut start_byte = 0usize;
    while start_byte < line.text.len() {
        let mut end_byte = start_byte;
        for (offset, ch) in line.text[start_byte..].char_indices().take(TARGET_CHARS) {
            end_byte = start_byte + offset + ch.len_utf8();
        }
        if end_byte <= start_byte {
            break;
        }
        let slice = &line.text[start_byte..end_byte];
        pieces.push(Line {
            page: line.page,
            text: slice.to_string(),
            start: line.start + start_byte,
            end: line.start + end_byte,
        });
        start_byte = end_byte;
    }
    pieces
}

fn token_count(path: &str, text: &str) -> usize {
    crate::documents::bm25::tokenize(&format!("{path} {text}")).len()
}

fn make_chunks(
    section_index: usize,
    section_path: &str,
    lines: &[Line],
    next_ordinal: &mut usize,
) -> Vec<ChunkDraft> {
    let mut chunks: Vec<ChunkDraft> = Vec::new();
    let mut current: Vec<Line> = Vec::new();
    let mut current_chars = 0usize;
    let mut overlap_text = String::new();

    let flush = |current: &mut Vec<Line>,
                 current_chars: &mut usize,
                 overlap_text: &mut String,
                 chunks: &mut Vec<ChunkDraft>,
                 next_ordinal: &mut usize| {
        if current.is_empty() {
            return;
        }
        let text = current
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let page_start = current.first().map(|line| line.page);
        let page_end = current.last().map(|line| line.page);
        let char_start = current
            .first()
            .map(|line| i32::try_from(line.start).unwrap_or(i32::MAX));
        let char_end = current
            .last()
            .map(|line| i32::try_from(line.end).unwrap_or(i32::MAX));
        chunks.push(ChunkDraft {
            section_index,
            ordinal: *next_ordinal,
            section_path: section_path.to_string(),
            text: text.clone(),
            page_start,
            page_end,
            char_start,
            char_end,
            token_count: token_count(section_path, &text),
        });
        *next_ordinal += 1;
        let chars: Vec<char> = text.chars().collect();
        let start = chars.len().saturating_sub(OVERLAP_CHARS);
        *overlap_text = chars[start..].iter().collect();
        current.clear();
        *current_chars = 0;
    };

    for original in lines {
        for line in split_long_line(original) {
            let len = line.text.chars().count();
            if !current.is_empty() && current_chars + len + 1 > TARGET_CHARS {
                flush(
                    &mut current,
                    &mut current_chars,
                    &mut overlap_text,
                    &mut chunks,
                    next_ordinal,
                );
                if !overlap_text.is_empty() {
                    let overlap_line = Line {
                        page: line.page,
                        text: overlap_text.clone(),
                        start: line.start,
                        end: line.start,
                    };
                    current_chars = overlap_line.text.chars().count();
                    current.push(overlap_line);
                    overlap_text.clear();
                }
            }
            current_chars += len + 1;
            current.push(line);
            if current_chars >= TARGET_CHARS {
                flush(
                    &mut current,
                    &mut current_chars,
                    &mut overlap_text,
                    &mut chunks,
                    next_ordinal,
                );
                overlap_text.clear();
            }
        }
    }
    flush(
        &mut current,
        &mut current_chars,
        &mut overlap_text,
        &mut chunks,
        next_ordinal,
    );
    chunks
}

/// Chunk extracted pages into parent sections and child passages.
pub fn chunk_document(document_title: &str, pages: &[ExtractedPage]) -> ChunkedDocument {
    let (_full, raw_lines) = build_lines(pages);
    let mut sections: Vec<SectionDraft> = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut current_lines: Vec<Line> = Vec::new();
    let mut current_path = String::new();
    let mut current_page: Option<i32> = None;
    let mut next_chunk_ordinal = 0usize;

    let flush_section = |sections: &mut Vec<SectionDraft>,
                         current_lines: &mut Vec<Line>,
                         current_path: &str,
                         next_chunk_ordinal: &mut usize| {
        if current_lines.is_empty() {
            return;
        }
        let text = current_lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let page_start = current_lines.first().map(|line| line.page);
        let page_end = current_lines.last().map(|line| line.page);
        let char_start = current_lines
            .first()
            .map(|line| i32::try_from(line.start).unwrap_or(i32::MAX));
        let char_end = current_lines
            .last()
            .map(|line| i32::try_from(line.end).unwrap_or(i32::MAX));
        let ordinal = sections.len();
        let chunks = make_chunks(ordinal, current_path, current_lines, next_chunk_ordinal);
        sections.push(SectionDraft {
            ordinal,
            section_path: current_path.to_string(),
            text: text.clone(),
            page_start,
            page_end,
            char_start,
            char_end,
            token_count: token_count(current_path, &text),
            chunks,
        });
        current_lines.clear();
    };

    for line in raw_lines {
        let page_changed = current_page.is_some() && current_page != Some(line.page);
        if page_changed {
            flush_section(
                &mut sections,
                &mut current_lines,
                &current_path,
                &mut next_chunk_ordinal,
            );
            current_page = Some(line.page);
        } else if current_page.is_none() {
            current_page = Some(line.page);
        }
        if let Some(level) = heading_level(&line.text) {
            if !current_lines.is_empty() {
                flush_section(
                    &mut sections,
                    &mut current_lines,
                    &current_path,
                    &mut next_chunk_ordinal,
                );
            }
            while stack.last().is_some_and(|(top, _)| *top >= level) {
                stack.pop();
            }
            stack.push((level, heading_text(&line.text)));
            current_path = if stack.is_empty() {
                document_title.to_string()
            } else {
                stack
                    .iter()
                    .map(|(_, heading)| heading.as_str())
                    .collect::<Vec<_>>()
                    .join(" > ")
            };
            continue;
        }
        if current_path.is_empty() {
            current_path = if stack.is_empty() {
                document_title.to_string()
            } else {
                stack
                    .iter()
                    .map(|(_, heading)| heading.as_str())
                    .collect::<Vec<_>>()
                    .join(" > ")
            };
        }
        current_lines.push(line);
    }
    flush_section(
        &mut sections,
        &mut current_lines,
        &current_path,
        &mut next_chunk_ordinal,
    );
    ChunkedDocument { sections }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uppercase_headings_and_blank_lines_are_handled() {
        let pages = vec![ExtractedPage {
            page: 1,
            text: "\nSTATEMENT SUMMARY\nAmount 100\n\n".to_string(),
        }];
        let chunked = chunk_document("Statement.pdf", &pages);
        let section = chunked.sections.first().expect("section");
        assert!(section.section_path.contains("STATEMENT SUMMARY"));
        assert_eq!(section.chunks.len(), 1);
        assert!(section.text.contains("Amount 100"));
    }

    #[test]
    fn long_lines_split_and_chunks_overlap() {
        let lines = (0..4)
            .map(|index| format!("line-{index} {}", "detail ".repeat(180)))
            .collect::<Vec<_>>();
        let pages = vec![ExtractedPage {
            page: 1,
            text: lines.join("\n"),
        }];
        let chunked = chunk_document("Long.pdf", &pages);
        let chunks = chunked.chunks();
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|chunk| !chunk.text.is_empty()));
        assert!(chunks.iter().all(|chunk| chunk.page_start == Some(1)));
        let long_single = vec![ExtractedPage {
            page: 1,
            text: "word ".repeat(800),
        }];
        let split = chunk_document("Split.pdf", &long_single);
        assert!(split.chunks().len() >= 2);
        assert!(
            split
                .chunks()
                .iter()
                .all(|chunk| chunk.text.chars().count() <= 1600)
        );
    }

    #[test]
    fn documents_without_headings_use_the_title_as_the_section_path() {
        let pages = vec![ExtractedPage {
            page: 1,
            text: "plain line one\nplain line two\n".to_string(),
        }];
        let chunked = chunk_document("Statement.pdf", &pages);
        assert_eq!(chunked.sections.len(), 1);
        assert_eq!(chunked.sections[0].section_path, "Statement.pdf");
    }
}
