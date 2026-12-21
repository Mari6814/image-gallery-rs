//! The little filter language shared by the web UI and the `find` CLI.
//!
//! `#tag`, `/location`, `@filename` or a bare word (matched against all
//! three). A leading `-` negates a term. Terms are ANDed.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Any,
    Tag,
    Path,
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub field: Field,
    pub needle: String,
    pub negated: bool,
}

/// The pieces of an image a filter can look at.
pub struct Target<'a> {
    pub name: &'a str,
    pub path: &'a str,
    pub tags: &'a [String],
    pub likes: i64,
}

pub fn parse(input: &str) -> Vec<Term> {
    input
        .split_whitespace()
        .filter_map(|raw| {
            let (negated, raw) = match raw.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, raw),
            };
            let (field, needle) = if let Some(rest) = raw.strip_prefix('#') {
                (Field::Tag, rest)
            } else if let Some(rest) = raw.strip_prefix('/') {
                (Field::Path, rest)
            } else if let Some(rest) = raw.strip_prefix('@') {
                (Field::Name, rest)
            } else {
                (Field::Any, raw)
            };
            if needle.is_empty() {
                return None;
            }
            Some(Term {
                field,
                needle: needle.to_lowercase(),
                negated,
            })
        })
        .collect()
}

impl Term {
    pub fn matches(&self, target: &Target<'_>) -> bool {
        let needle = self.needle.as_str();
        let real_tag = || {
            target
                .tags
                .iter()
                .any(|tag| tag.to_lowercase().contains(needle))
        };
        // #liked / #disliked are implied by the like counter. They only exist
        // in the #tag form, not for bare words.
        let implied_tag = || {
            (needle == "liked" && target.likes > 0) || (needle == "disliked" && target.likes < 0)
        };
        let path = || target.path.to_lowercase().contains(needle);
        let name = || target.name.to_lowercase().contains(needle);
        match self.field {
            Field::Tag => real_tag() || implied_tag(),
            Field::Path => path(),
            Field::Name => name(),
            Field::Any => real_tag() || path() || name(),
        }
    }
}

pub fn matches(terms: &[Term], target: &Target<'_>) -> bool {
    terms.iter().all(|term| {
        if term.negated {
            !term.matches(target)
        } else {
            term.matches(target)
        }
    })
}

/// Convenience for one-shot use: parse and match a query string.
pub fn matches_query(query: &str, target: &Target<'_>) -> bool {
    matches(&parse(query), target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target<'a>(name: &'a str, path: &'a str, tags: &'a [String], likes: i64) -> Target<'a> {
        Target {
            name,
            path,
            tags,
            likes,
        }
    }

    #[test]
    fn parses_fields_and_negation() {
        let terms = parse("#cat /nature @lake bare -#blurry");
        assert_eq!(terms.len(), 5);
        assert_eq!(terms[0].field, Field::Tag);
        assert_eq!(terms[0].needle, "cat");
        assert_eq!(terms[1].field, Field::Path);
        assert_eq!(terms[2].field, Field::Name);
        assert_eq!(terms[3].field, Field::Any);
        assert!(terms[4].negated);
        assert_eq!(terms[4].field, Field::Tag);
        assert!(parse("# / @ -").is_empty());
    }

    #[test]
    fn matches_all_three_fields_by_default() {
        let tags = vec!["water".to_string()];
        let image = target("lake.jpg", "nature/lake.jpg", &tags, 0);
        assert!(matches_query("lake", &image));
        assert!(matches_query("nature", &image));
        assert!(matches_query("water", &image));
        assert!(!matches_query("city", &image));
    }

    #[test]
    fn liked_and_disliked_are_implied_tags() {
        let tags: Vec<String> = Vec::new();
        assert!(matches_query("#liked", &target("a.jpg", "a.jpg", &tags, 2)));
        assert!(!matches_query(
            "#liked",
            &target("a.jpg", "a.jpg", &tags, 0)
        ));
        assert!(!matches_query(
            "#liked",
            &target("a.jpg", "a.jpg", &tags, -1)
        ));
        assert!(matches_query(
            "#disliked",
            &target("a.jpg", "a.jpg", &tags, -1)
        ));
        assert!(!matches_query(
            "#disliked",
            &target("a.jpg", "a.jpg", &tags, 0)
        ));
        assert!(matches_query(
            "-#liked",
            &target("a.jpg", "a.jpg", &tags, -1)
        ));
        assert!(matches_query(
            "#liked /a",
            &target("a.jpg", "a.jpg", &tags, 1)
        ));
        // Bare words do not use the implied tags.
        assert!(!matches_query("liked", &target("a.jpg", "a.jpg", &tags, 1)));
    }

    #[test]
    fn respects_field_prefixes_and_negation() {
        let tags = vec!["water".to_string(), "calm".to_string()];
        let image = target("lake.jpg", "nature/lake.jpg", &tags, 0);
        assert!(matches_query("#water", &image));
        assert!(!matches_query("#city", &image));
        assert!(matches_query("/nature", &image));
        assert!(!matches_query("/city", &image));
        assert!(matches_query("@lake", &image));
        assert!(!matches_query("@city", &image));
        assert!(matches_query("-#city", &image));
        assert!(!matches_query("-#water", &image));
        assert!(matches_query("#water /nature @lake", &image));
        assert!(!matches_query("#water #city", &image));
    }
}
