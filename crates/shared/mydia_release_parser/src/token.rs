use crate::candidate::Candidate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BracketContext {
    Bracket,
    Paren,
    Brace,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub value: String,
    pub byte_offset: usize,
    pub byte_length: usize,
    pub bracket_context: Option<BracketContext>,
    pub bracket_offset: Option<usize>,
    pub candidates: Vec<Candidate>,
}

impl Token {
    pub fn end_offset(&self) -> usize {
        self.byte_offset + self.byte_length
    }
}
