//! `MetadataRelay.Metrics`: in-memory counters rendered as Prometheus text.

use std::collections::BTreeMap;
use std::sync::Mutex;

type Labels = Vec<(&'static str, String)>;

#[derive(Debug, Default)]
pub struct Metrics {
    counters: Mutex<BTreeMap<&'static str, BTreeMap<Labels, u64>>>,
}

impl Metrics {
    pub fn new() -> Metrics {
        Metrics::default()
    }

    /// `Metrics.inc(name, labels)`: labels are sorted, so their order at the
    /// call site does not matter.
    pub fn inc(&self, name: &'static str, labels: &[(&'static str, &str)]) {
        let mut key: Labels = labels.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
        key.sort();
        let mut counters = self
            .counters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *counters.entry(name).or_default().entry(key).or_insert(0) += 1;
    }

    /// `Metrics.format/0`: per name a `# TYPE <name> counter` line then one
    /// line per label set, blocks joined by a blank line, no trailing newline.
    /// Names come in sorted order (a small Elixir map); label sets, which come
    /// in ETS order in Elixir, are sorted too.
    pub fn render(&self) -> String {
        let counters = self
            .counters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let blocks: Vec<String> = counters
            .iter()
            .map(|(name, series)| {
                let mut lines = vec![format!("# TYPE {name} counter")];
                for (labels, value) in series {
                    if labels.is_empty() {
                        lines.push(format!("{name} {value}"));
                    } else {
                        let labels: Vec<String> =
                            labels.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
                        lines.push(format!("{name}{{{}}} {value}", labels.join(",")));
                    }
                }
                lines.join("\n")
            })
            .collect();
        blocks.join("\n\n")
    }
}
