// SPDX-License-Identifier: Apache-2.0
//! Russian (`ru`) for the strings built in Rust, keyed by the English text and sorted by it (byte order; a test
//! checks). Plurals: `one|few|many` keyed by the English plural form ([`super::plural`]).

pub(super) const TABLE: &[(&str, &str)] = &[
    ("Friday", "Пятница"),
    ("Monday", "Понедельник"),
    ("Saturday", "Суббота"),
    ("Settings", "Настройки"),
    ("Sunday", "Воскресенье"),
    ("Thursday", "Четверг"),
    ("Tuesday", "Вторник"),
    ("Wednesday", "Среда"),
    (
        "{n} notifications",
        "{n} уведомление|{n} уведомления|{n} уведомлений",
    ),
];
