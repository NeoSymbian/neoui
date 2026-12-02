// SPDX-License-Identifier: Apache-2.0
//! Armenian (`hy`) for the strings built in Rust, keyed by the English text and sorted by it (byte order; a test
//! checks). Plurals: `one|other` keyed by the English plural form ([`super::plural`]).

pub(super) const TABLE: &[(&str, &str)] = &[
    ("Friday", "Ուրբաթ"),
    ("Monday", "Երկուշաբթի"),
    ("Saturday", "Շաբաթ"),
    ("Settings", "Կարգավորումներ"),
    ("Sunday", "Կիրակի"),
    ("Thursday", "Հինգշաբթի"),
    ("Tuesday", "Երեքշաբթի"),
    ("Wednesday", "Չորեքշաբթի"),
    ("{n} notifications", "{n} ծանուցում|{n} ծանուցում"),
];
