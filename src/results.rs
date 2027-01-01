use crate::Hit;
use std::collections::{HashMap, HashSet};

/// One file in a search. The first offer supplies the default name and result ID.
/// A peer may share the same bytes under several names.
#[derive(Debug, Clone)]
pub struct ResultGroup {
    pub offers: Vec<Hit>,
    pub sources: usize,
}

pub(crate) fn group(hits: &[Hit]) -> Vec<ResultGroup> {
    let mut groups = Vec::<ResultGroup>::new();
    let mut positions = HashMap::new();
    let mut sources = HashSet::new();
    for h in hits {
        let key = (h.offer.sha256, h.offer.file_size);
        let index = *positions.entry(key).or_insert_with(|| {
            groups.push(ResultGroup {
                offers: vec![],
                sources: 0,
            });
            groups.len() - 1
        });
        let group = &mut groups[index];
        if sources.insert((index, &h.public_key)) {
            group.sources += 1;
        }
        group.offers.push(h.clone());
    }
    groups
}
