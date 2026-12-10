use super::*;

/// What dateparser 1.5.1 gives with htmldate's settings for the strings htmldate sent it on the
/// fork's test pages (None: no date).
#[test]
fn strings_from_the_test_pages() {
    let cases: &[(&str, Option<&str>)] = &[
        ("Hire the top 3% of freelance talentCopyright 2010", None),
        ("40-jähriges Jubiläum 2008", None),
        ("ausmachen. Am 5. Okotober 2003 feierte hier der", None),
        ("Feb. 19 2020", Some("2020-02-19T00:00:00")),
        ("8.Dezember 2010 um 09:43 · Rezepte von Mutti · 6", None),
        (", Darm\u{ad}stadt, 2011, S. 13", None),
        ("Copyright © 2001 - 2020 n2", None),
        ("16 marca 2021", Some("2021-03-16T00:00:00")),
        ("opublikowano: 7 kwietnia 2021", None),
        ("22 Sep,2021 1632hrs IST", None),
        ("Германия 15 августа 2016, 13:43", None),
        ("15 августа 2016, 13:43", Some("2016-08-15T13:43:00")),
        ("Jan 04 09:34 2021", Some("2021-01-04T09:34:00")),
        ("15 avril, 2 et 6 Mai 19", None),
        ("MuP Verlag GmbH Nymphenburgerstraße 20b 80335", None),
        ("26 | 01 | 2022", Some("2022-01-26T00:00:00")),
        ("Von Deutscher Tennis Bund 4. 2. 2022", None),
        ("4. 2. 2022.", Some("2022-04-02T00:00:00")),
        ("Landladen April bis Juni: Montag – Sonntag: 08–18", None),
        ("3 de mayo de 202221:25", None),
        ("3 de mayo de 2022", Some("2022-05-03T00:00:00")),
        ("miércoles, 4 de mayo de 202207:59", None),
        ("miércoles, 4 de mayo de 2022", Some("2022-05-04T00:00:00")),
        ("Angewandte Chemie: Presseinfo 46/2023", None),
        ("Copyright 2023 - 5", None),
        ("Fri Feb 18 10:27:24 2022", Some("2022-02-18T10:27:24")),
        ("Managua, Nicaragua 26, Abril, 2022 7:43", None),
        ("27 de Abr de 2022", Some("2022-04-27T00:00:00")),
        ("Viernes, 22 de Abril de 2022", Some("2022-04-22T00:00:00")),
        ("Actualizado el: 19 abril 2022 9:12", None),
        ("Ciclismo | 13 abril de 2022", None),
        ("13 abril de 2022", Some("2022-04-13T00:00:00")),
        ("Jueves 28 de Abril de 2022 5:03 PM", Some("2022-04-28T17:03:00")),
        ("Detalles Publicado: Jueves, 21 Abril 2022 04:45", None),
        ("Publicado: Jueves, 21 Abril 2022 04:45", None),
    ];
    for (text, expected) in cases {
        let found = parse(text).map(|date| date.format("%Y-%m-%dT%H:%M:%S").to_string());
        assert_eq!(found.as_deref(), *expected, "{text}");
    }
}
