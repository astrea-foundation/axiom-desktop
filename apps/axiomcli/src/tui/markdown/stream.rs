use std::ops::Range;

use super::{
    model::{MarkdownStyles, RenderedDocument},
    parse,
    render::{self, append_document},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderKey {
    width: usize,
    styles: MarkdownStyles,
    ascii: bool,
}

/// Retains completed top-level blocks while an assistant response streams.
///
/// The mutable tail is still parsed from source, which keeps this early
/// implementation straightforward and correct. Previous messages become a
/// cache hit, and long responses only re-render the newest Markdown block.
#[derive(Clone, Debug, Default)]
pub(in crate::tui) struct StreamingMarkdownRenderer {
    key: Option<RenderKey>,
    seen_source: String,
    frozen_source_bytes: usize,
    // The stable prefix stays in current. Only truncate the previous preview.
    frozen_lengths: [usize; 4],
    current: RenderedDocument,
}

impl StreamingMarkdownRenderer {
    pub(in crate::tui) fn render(
        &mut self,
        source: &str,
        width: usize,
        styles: MarkdownStyles,
        ascii: bool,
    ) -> &RenderedDocument {
        let key = RenderKey {
            width: width.max(4),
            styles,
            ascii,
        };
        let append_only = source.starts_with(&self.seen_source);
        if self.key != Some(key) || !append_only {
            self.reset(key);
        } else if source == self.seen_source {
            return &self.current;
        }
        self.seen_source.push_str(&source[self.seen_source.len()..]);
        let [rows, links, code, blocks] = self.frozen_lengths;
        self.current.lines.truncate(rows);
        self.current.line_sources.truncate(rows);
        self.current.hyperlinks.truncate(links);
        self.current.code_blocks.truncate(code);
        self.current.blocks.truncate(blocks);
        while self.frozen_source_bytes < source.len() {
            let tail = &source[self.frozen_source_bytes..];
            let preview = render_source(tail, key);
            let checkpoint = preview.stable_source_prefix.min(tail.len());
            let stable = checkpoint > 0 && tail.is_char_boundary(checkpoint);
            let mut rendered = if stable && checkpoint < tail.len() {
                render_source(&tail[..checkpoint], key)
            } else {
                preview
            };
            shift_source_offsets(&mut rendered, self.frozen_source_bytes);
            let gap = !self.current.lines.is_empty();
            append_document(&mut self.current, rendered, gap);
            if !stable {
                break;
            }
            self.frozen_source_bytes += checkpoint;
            self.frozen_lengths = [
                self.current.lines.len(),
                self.current.hyperlinks.len(),
                self.current.code_blocks.len(),
                self.current.blocks.len(),
            ];
        }
        self.current.stable_source_prefix = self.frozen_source_bytes;
        &self.current
    }

    fn reset(&mut self, key: RenderKey) {
        *self = Self {
            key: Some(key),
            ..Self::default()
        };
    }
}

#[cfg(test)]
thread_local! {
    static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn render_source(source: &str, key: RenderKey) -> RenderedDocument {
    #[cfg(test)]
    PARSES.with(|n| n.set(n.get() + 1));
    let document = parse::parse(source);
    render::render(source, &document, key.width, key.styles, key.ascii)
}

fn shift_source_offsets(output: &mut RenderedDocument, offset: usize) {
    for source in output.line_sources.iter_mut().flatten() {
        shift_range(source, offset);
    }
    for link in &mut output.hyperlinks {
        shift_range(&mut link.source, offset);
    }
    for block in &mut output.code_blocks {
        shift_range(&mut block.source, offset);
    }
    for block in &mut output.blocks {
        shift_range(&mut block.source, offset);
    }
}

fn shift_range(range: &mut Range<usize>, offset: usize) {
    range.start = range.start.saturating_add(offset);
    range.end = range.end.saturating_add(offset);
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Style};

    use super::*;

    fn styles() -> MarkdownStyles {
        MarkdownStyles {
            text: Style::default().fg(Color::White),
            muted: Style::default().fg(Color::DarkGray),
            accent: Style::default().fg(Color::Magenta),
            accent_bright: Style::default().fg(Color::LightMagenta),
            code: Style::default().fg(Color::Cyan),
            code_surface: Style::default().fg(Color::White).bg(Color::Black),
            border: Style::default().fg(Color::DarkGray),
            quote: Style::default().fg(Color::Magenta),
            link: Style::default().fg(Color::LightMagenta),
            warning: Style::default().fg(Color::Yellow),
            success: Style::default().fg(Color::Green),
            truecolor: false,
        }
    }

    fn plain(output: &RenderedDocument) -> Vec<String> {
        output
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn freezes_completed_blocks_and_matches_a_one_shot_render() {
        let source = "# Result\n\nFirst paragraph.\n\n- one\n- two\n\nFinal **words**.";
        let mut streaming = StreamingMarkdownRenderer::default();
        for end in source
            .char_indices()
            .map(|(index, character)| index + character.len_utf8())
        {
            let _ = streaming.render(&source[..end], 32, styles(), false);
        }
        assert!(streaming.frozen_source_bytes > 0);
        let expected = render_source(
            source,
            RenderKey {
                width: 32,
                styles: styles(),
                ascii: false,
            },
        );
        assert_eq!(plain(&streaming.current), plain(&expected));
    }

    #[test]
    fn stable_prefix_is_reused_and_unchanged_renders_do_not_parse() {
        let mut renderer = StreamingMarkdownRenderer::default();
        let mut source = "completed paragraph\n\n".repeat(200);
        source.push_str("tail");
        renderer.render(&source, 80, styles(), false);
        let frozen = renderer.frozen_source_bytes;
        assert!(frozen > 0);
        let first = renderer.current.lines[0].spans.as_ptr();
        PARSES.with(|n| n.set(0));
        let start = std::time::Instant::now();
        for _ in 0..100 {
            source.push('x');
            renderer.render(&source, 80, styles(), false);
            renderer.render(&source, 80, styles(), false);
        }
        eprintln!(
            "100 appends and 100 unchanged renders: {:?}, {} parses",
            start.elapsed(),
            PARSES.with(std::cell::Cell::get)
        );
        assert_eq!(PARSES.with(std::cell::Cell::get), 100);
        assert_eq!(renderer.current.lines[0].spans.as_ptr(), first);
        let start = std::time::Instant::now();
        renderer.render(&source, 50, styles(), false);
        eprintln!("resize: {:?}", start.elapsed());
        assert!(PARSES.with(std::cell::Cell::get) > 100);
    }

    #[test]
    fn non_append_edits_and_width_changes_reset_safely() {
        let mut streaming = StreamingMarkdownRenderer::default();
        let _ = streaming.render("one\n\ntwo", 30, styles(), false);
        let edited = streaming.render("replacement", 12, styles(), false);
        assert_eq!(plain(edited), ["replacement"]);
        assert_eq!(streaming.frozen_source_bytes, 0);
    }
}
