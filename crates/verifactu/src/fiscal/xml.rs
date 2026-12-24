//! The `Veri*FACTU` wire serializer. Namespaces: wrapper elements live
//! in SLR, record/payload elements in SI; each record root re-declares
//! its own `xmlns:sum1` (AEAT's own signed example's shape) so a signed
//! record stays digest-stable under DOM extraction at AEAT.

use crate::domain::chain::{render_amount, ChainKind, ChainRecord};
use crate::domain::money::Money;
use crate::domain::series;

use crate::fiscal::{
    rules, DetalleDesglose, EmissionContext, FacturaId, IdOtroType, IdentificacionDestinatario,
    Modality, Obligado, RechazoPrevio, SistemaInformaticoConfig,
};

pub(crate) const NS_SUMINISTRO: &str = "https://www2.agenciatributaria.gob.es/static_files/common/internet/dep/aplicaciones/es/aeat/tike/cont/ws/SuministroInformacion.xsd";
const NS_LR: &str = "https://www2.agenciatributaria.gob.es/static_files/common/internet/dep/aplicaciones/es/aeat/tike/cont/ws/SuministroLR.xsd";
pub(crate) const NS_SOAP_ENV: &str = "http://schemas.xmlsoap.org/soap/envelope/";

/// AEAT's own signed example's SI prefix.
const P_SF: &str = "sum1";
const P_LR: &str = "sumLR";
pub(crate) const P_ENV: &str = "soapenv";

/// The only value `VersionType` admits.
pub(crate) const ID_VERSION: &str = "1.0";
/// `01` = SHA-256, the only admitted `TipoHuella` (HS §2).
const TIPO_HUELLA: &str = "01";

/// Past ~40k nesting the tree's recursive `Drop` would abort the process
/// (fuzz-found); 16 is already far past AEAT's ≤6-deep documents.
const MAX_ELEMENT_DEPTH: usize = 16;

/// A refusal names the field and the rule it breaks, never a party's
/// NIF, ID or name nor other free text the caller supplied (one
/// offending character, a length or a count may stay): the text reaches
/// a consumer's logs and incident records.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SerializeError {
    #[error("field {field}: {problem}")]
    Field {
        field: &'static str,
        problem: String,
    },
    #[error("cardinality of {element}: {problem}")]
    Cardinality {
        element: &'static str,
        problem: String,
    },
}

/// A literal `\r` is normalized to `\n` by any XML processor (W3C XML 1.0
/// §2.11); only the `&#xD;` character reference survives a DOM round-trip
/// at AEAT byte-for-byte, so it is the only CR spelling signed text (and
/// the huella recompute) can carry.
pub(crate) fn escape_text(input: &str) -> std::borrow::Cow<'_, str> {
    if !input
        .bytes()
        .any(|b| matches!(b, b'&' | b'<' | b'>' | b'\r'))
    {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            _ => out.push(ch),
        }
    }
    std::borrow::Cow::Owned(out)
}

fn integer_digits(rendered: &str) -> usize {
    rendered
        .split('.')
        .next()
        .unwrap_or(rendered)
        .trim_start_matches(['+', '-'])
        .chars()
        .count()
}

/// Rejects before a byte renders: originals are immutable once committed
/// — an AEAT rejection of the shape post-commit has no remedy.
fn check_importe_sgn_12_2(field: &'static str, amount: Money) -> Result<(), SerializeError> {
    let rendered = render_amount(amount);
    let digits = integer_digits(&rendered);
    if digits > 12 {
        return Err(SerializeError::Field {
            field,
            problem: format!(
                "rendered {rendered}: {digits} integer digits exceed ImporteSgn12.2Type's 12"
            ),
        });
    }
    Ok(())
}

/// The integer-digit half only; the sign half lives in the caller.
fn check_tipo_2_2(field: &'static str, rate: Money) -> Result<(), SerializeError> {
    let rendered = render_amount(rate);
    let digits = integer_digits(&rendered);
    if digits > 3 {
        return Err(SerializeError::Field {
            field,
            problem: format!(
                "rendered {rendered}: {digits} integer digits exceed Tipo2.2Type's 3 (max 999)"
            ),
        });
    }
    Ok(())
}

/// `FacturasRectificadas` or `FacturasSustituidas`, absent when empty.
fn facturas_node(out: &mut String, list: &str, item: &str, facturas: &[FacturaId]) {
    if facturas.is_empty() {
        return;
    }
    out.extend(["<", list, ">"]);
    for factura in facturas {
        out.extend(["<", item, ">"]);
        tag(out, "sum1:IDEmisorFactura", &factura.nif);
        tag(out, "sum1:NumSerieFactura", &factura.num_serie);
        tag(
            out,
            "sum1:FechaExpedicionFactura",
            factura.fecha_expedicion.as_str(),
        );
        out.extend(["</", item, ">"]);
    }
    out.extend(["</", list, ">"]);
}

pub(crate) fn tag(out: &mut String, name: &str, text: &str) {
    out.push('<');
    out.push_str(name);
    out.push('>');
    out.push_str(&escape_text(text));
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// Validated once at emitter construction, not re-validated here.
fn sistema_informatico(sif: &SistemaInformaticoConfig) -> String {
    let mut out = String::new();
    out.push('<');
    out.push_str(P_SF);
    out.push_str(":SistemaInformatico>");
    tag(&mut out, "sum1:NombreRazon", &sif.nombre_razon);
    tag(&mut out, "sum1:NIF", &sif.nif);
    tag(
        &mut out,
        "sum1:NombreSistemaInformatico",
        &sif.nombre_sistema_informatico,
    );
    tag(
        &mut out,
        "sum1:IdSistemaInformatico",
        &sif.id_sistema_informatico,
    );
    tag(&mut out, "sum1:Version", &sif.version);
    tag(&mut out, "sum1:NumeroInstalacion", &sif.numero_instalacion);
    tag(
        &mut out,
        "sum1:TipoUsoPosibleSoloVerifactu",
        sif.uso_posible.wire(),
    );
    tag(
        &mut out,
        "sum1:TipoUsoPosibleMultiOT",
        TIPO_USO_POSIBLE_MULTI_OT,
    );
    tag(
        &mut out,
        "sum1:IndicadorMultiplesOT",
        INDICADOR_MULTIPLES_OT,
    );
    out.push_str("</sum1:SistemaInformatico>");
    out
}

/// `N`: this crate keeps one obligado tributario per installation
/// (`NumeroInstalacion`), so no installation can serve several.
const TIPO_USO_POSIBLE_MULTI_OT: &str = "N";

/// `N`: the installation serves a single obligado (see above).
const INDICADOR_MULTIPLES_OT: &str = "N";

/// Every `RegistroAnterior` field rides the record's seal-populated
/// `prev` — wire and sealed reference cannot disagree.
fn encadenamiento(record: &ChainRecord) -> Result<String, SerializeError> {
    let mut out = String::from("<sum1:Encadenamiento>");
    match &record.prev {
        None => tag(&mut out, "sum1:PrimerRegistro", "S"),
        Some(prev) => {
            check_nif("RegistroAnterior/IDEmisorFactura", &prev.issuer)?;
            let num_serie = series::format(&prev.serie, prev.number);
            check_num_serie("RegistroAnterior/NumSerieFactura", &num_serie)?;
            out.push_str("<sum1:RegistroAnterior>");
            tag(&mut out, "sum1:IDEmisorFactura", &prev.issuer);
            tag(&mut out, "sum1:NumSerieFactura", &num_serie);
            tag(
                &mut out,
                "sum1:FechaExpedicionFactura",
                prev.fecha_expedicion.as_str(),
            );
            tag(&mut out, "sum1:Huella", &prev.huella);
            out.push_str("</sum1:RegistroAnterior>");
        }
    }
    out.push_str("</sum1:Encadenamiento>");
    Ok(out)
}

/// `NIFType` is any 9 characters; every NIF, NIE and CIF is 9 ASCII
/// alphanumerics — anything else (edge whitespace the huella cadena
/// would trim, a non-ASCII character AEAT's validator counts twice) can
/// only be a typo, refused before it is hashed. The refusal never
/// echoes the value: a NIF names a party.
pub(crate) fn check_nif(field: &'static str, nif: &str) -> Result<(), SerializeError> {
    if nif.len() == 9 && nif.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Ok(());
    }
    Err(SerializeError::Field {
        field,
        problem: String::from("a NIF is 9 ASCII alphanumerics (NIFType)"),
    })
}

/// AEAT measures `maxLength` in UTF-16 code units, not the characters
/// XSD speaks of: a supplementary-plane character (an emoji) costs two.
/// Live-confirmed at pruebas 2026-10-11: a 500-char
/// `DescripcionOperacion` ending in one emoji (501 units) is refused
/// with 1100, while emoji and BMP text beyond Latin-1 well inside the
/// limit are `Correcto`.
fn check_max(field: &'static str, value: &str, max: usize) -> Result<(), SerializeError> {
    let units = value.encode_utf16().count();
    if units > max {
        return Err(SerializeError::Field {
            field,
            problem: format!(
                "max {max} chars as AEAT counts them (UTF-16 code units — an emoji is 2), \
                 got {units}"
            ),
        });
    }
    Ok(())
}

/// Characters outside XML 1.0's `Char` production (the C0 controls but
/// `#x9 | #xA | #xD`, `U+FFFE`, `U+FFFF`) cannot be escaped into XML
/// validity; the predicate is the read side's [`is_char_code`] — one
/// `Char` law for both edges.
fn check_xml_chars(field: &'static str, value: &str) -> Result<(), SerializeError> {
    match value.chars().find(|ch| !is_char_code(u32::from(*ch))) {
        Some(offender) => Err(SerializeError::Field {
            field,
            problem: format!("character {offender:?} is not legal XML 1.0 (Char production)"),
        }),
        None => Ok(()),
    }
}

pub(crate) fn check_text(
    field: &'static str,
    value: &str,
    max: usize,
) -> Result<(), SerializeError> {
    check_max(field, value, max)?;
    check_xml_chars(field, value)
}

/// `IdSistemaInformatico`: both positions filled, each an uppercase
/// letter but Ñ, or a digit (AEAT Validaciones §3.1.5).
pub(crate) fn check_id_sistema_informatico(
    field: &'static str,
    id: &str,
) -> Result<(), SerializeError> {
    if id.len() == 2
        && id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Ok(());
    }
    Err(SerializeError::Field {
        field,
        problem: String::from("two of A-Z or 0-9 (AEAT Validaciones §3.1.5)"),
    })
}

/// `NumSerieFactura` (`TextoIDFacturaType`, 1..=60): printable ASCII
/// only — the printed QR carries it, and the QR law admits ASCII
/// 32..=126 — and no edge whitespace, because the huella cadena trims
/// it while the wire renders it verbatim.
pub(crate) fn check_num_serie(field: &'static str, value: &str) -> Result<(), SerializeError> {
    let problem = if let Some(offender) = value.chars().find(|ch| !matches!(ch, ' '..='~')) {
        format!("{offender:?} is not printable ASCII (32..=126)")
    } else if value.is_empty() || value.len() > 60 {
        format!("must be 1..=60 chars, got {}", value.len())
    } else if value.trim() != value {
        String::from("carries edge whitespace the huella would trim (HS §3)")
    } else {
        return Ok(());
    };
    Err(SerializeError::Field { field, problem })
}

/// SI.xsd's `CountryType2` enumeration, sorted (ISO 3166-1 alpha-2 as
/// AEAT admits it) — `xsd_enumerations` pins it to the schema.
pub const CODIGOS_PAIS: [&str; 246] = [
    "AD", "AE", "AF", "AG", "AI", "AL", "AM", "AO", "AQ", "AR", "AS", "AT", "AU", "AW", "AZ", "BA",
    "BB", "BD", "BE", "BF", "BG", "BH", "BI", "BJ", "BM", "BN", "BO", "BQ", "BR", "BS", "BT", "BV",
    "BW", "BY", "BZ", "CA", "CC", "CD", "CF", "CG", "CH", "CI", "CK", "CL", "CM", "CN", "CO", "CR",
    "CU", "CV", "CW", "CX", "CY", "CZ", "DE", "DJ", "DK", "DM", "DO", "DZ", "EC", "EE", "EG", "ER",
    "ES", "ET", "FI", "FJ", "FK", "FM", "FO", "FR", "GA", "GB", "GD", "GE", "GG", "GH", "GI", "GL",
    "GM", "GN", "GQ", "GR", "GS", "GT", "GU", "GW", "GY", "HK", "HM", "HN", "HR", "HT", "HU", "ID",
    "IE", "IL", "IM", "IN", "IO", "IQ", "IR", "IS", "IT", "JE", "JM", "JO", "JP", "KE", "KG", "KH",
    "KI", "KM", "KN", "KP", "KR", "KW", "KY", "KZ", "LA", "LB", "LC", "LI", "LK", "LR", "LS", "LT",
    "LU", "LV", "LY", "MA", "MC", "MD", "ME", "MG", "MH", "MK", "ML", "MM", "MN", "MO", "MP", "MR",
    "MS", "MT", "MU", "MV", "MW", "MX", "MY", "MZ", "NA", "NC", "NE", "NF", "NG", "NI", "NL", "NO",
    "NP", "NR", "NU", "NZ", "OM", "PA", "PE", "PF", "PG", "PH", "PK", "PL", "PM", "PN", "PR", "PS",
    "PT", "PW", "PY", "QA", "QU", "RE", "RO", "RS", "RU", "RW", "SA", "SB", "SC", "SD", "SE", "SG",
    "SH", "SI", "SK", "SL", "SM", "SN", "SO", "SR", "SS", "ST", "SV", "SX", "SY", "SZ", "TC", "TD",
    "TF", "TG", "TH", "TJ", "TK", "TL", "TM", "TN", "TO", "TR", "TT", "TV", "TW", "TZ", "UA", "UG",
    "UM", "US", "UY", "UZ", "VA", "VC", "VE", "VG", "VI", "VN", "VU", "WF", "WS", "XB", "XG", "XN",
    "XU", "YE", "YT", "ZA", "ZM", "ZW",
];

/// Serializes one `RegistroAlta` as a standalone document — the signer's
/// signing unit (AEAT's own signed example is exactly this document).
///
/// # Panics
/// Panics through [`series::format`] when the correlative exceeds the
/// 8-digit capacity.
#[allow(clippy::too_many_lines)]
pub(crate) fn registro_alta(
    record: &ChainRecord,
    ctx: &EmissionContext<'_>,
    obligado: &Obligado,
    sif: &SistemaInformaticoConfig,
    modality: Modality,
) -> Result<String, SerializeError> {
    let ChainKind::Alta {
        issuer,
        serie,
        number,
        fecha_expedicion,
        tipo_factura,
        cuota_total,
        importe_total,
        fecha_huso_gen,
    } = &record.kind
    else {
        return Err(SerializeError::Field {
            field: "RegistroAlta",
            problem: String::from("record kind is not Alta"),
        });
    };
    check_alta(
        ctx,
        obligado,
        issuer,
        fecha_expedicion,
        *cuota_total,
        *importe_total,
    )?;
    let num_serie = series::format(serie, *number);
    check_num_serie("IDFactura/NumSerieFactura", &num_serie)?;
    if modality == Modality::Remission {
        rules::check_alta(
            ctx,
            *tipo_factura,
            fecha_expedicion,
            fecha_huso_gen,
            &num_serie,
            *importe_total,
        )?;
    }
    let descripcion = ctx
        .descripcion_operacion
        .expect("check_alta established the descripcion");

    let mut out = String::with_capacity(2048);
    out.push_str("<sum1:RegistroAlta xmlns:sum1=\"");
    out.push_str(NS_SUMINISTRO);
    out.push_str("\">");
    tag(&mut out, "sum1:IDVersion", ID_VERSION);
    out.push_str("<sum1:IDFactura>");
    tag(&mut out, "sum1:IDEmisorFactura", issuer);
    tag(&mut out, "sum1:NumSerieFactura", &num_serie);
    tag(
        &mut out,
        "sum1:FechaExpedicionFactura",
        fecha_expedicion.as_str(),
    );
    out.push_str("</sum1:IDFactura>");
    if let Some(ref_ext) = ctx.ref_externa {
        tag(&mut out, "sum1:RefExterna", ref_ext);
    }
    tag(&mut out, "sum1:NombreRazonEmisor", &obligado.nombre_razon);
    if let Some(subsanacion) = ctx.subsanacion {
        tag(&mut out, "sum1:Subsanacion", subsanacion.wire());
    }
    if let Some(rechazo) = ctx.rechazo_previo {
        tag(&mut out, "sum1:RechazoPrevio", rechazo.wire());
    }
    tag(&mut out, "sum1:TipoFactura", tipo_factura.as_str());
    if let Some(tipo_rect) = ctx.tipo_rectificativa {
        tag(&mut out, "sum1:TipoRectificativa", tipo_rect.wire());
    }
    facturas_node(
        &mut out,
        "sum1:FacturasRectificadas",
        "sum1:IDFacturaRectificada",
        ctx.facturas_rectificadas,
    );
    facturas_node(
        &mut out,
        "sum1:FacturasSustituidas",
        "sum1:IDFacturaSustituida",
        ctx.facturas_sustituidas,
    );
    if let Some(rectificacion) = &ctx.importe_rectificacion {
        out.push_str("<sum1:ImporteRectificacion>");
        tag(
            &mut out,
            "sum1:BaseRectificada",
            &render_amount(rectificacion.base_rectificada),
        );
        tag(
            &mut out,
            "sum1:CuotaRectificada",
            &render_amount(rectificacion.cuota_rectificada),
        );
        if let Some(recargo) = rectificacion.cuota_recargo_rectificado {
            tag(
                &mut out,
                "sum1:CuotaRecargoRectificado",
                &render_amount(recargo),
            );
        }
        out.push_str("</sum1:ImporteRectificacion>");
    }
    if let Some(fecha_operacion) = &ctx.fecha_operacion {
        tag(&mut out, "sum1:FechaOperacion", fecha_operacion.as_str());
    }
    tag(&mut out, "sum1:DescripcionOperacion", descripcion);
    if let Some(macrodato) = ctx.macrodato {
        tag(&mut out, "sum1:Macrodato", macrodato.wire());
    }
    if !ctx.destinatarios.is_empty() {
        out.push_str("<sum1:Destinatarios>");
        for destinatario in ctx.destinatarios {
            out.push_str("<sum1:IDDestinatario>");
            tag(&mut out, "sum1:NombreRazon", &destinatario.nombre_razon);
            match &destinatario.identificacion {
                IdentificacionDestinatario::Nif(nif) => {
                    tag(&mut out, "sum1:NIF", nif);
                }
                IdentificacionDestinatario::Otro(otro) => {
                    out.push_str("<sum1:IDOtro>");
                    if let Some(pais) = &otro.codigo_pais {
                        tag(&mut out, "sum1:CodigoPais", pais);
                    }
                    tag(&mut out, "sum1:IDType", otro.id_type.wire());
                    tag(&mut out, "sum1:ID", &otro.id);
                    out.push_str("</sum1:IDOtro>");
                }
            }
            out.push_str("</sum1:IDDestinatario>");
        }
        out.push_str("</sum1:Destinatarios>");
    }
    out.push_str("<sum1:Desglose>");
    for detalle in ctx.desglose {
        out.push_str(&detalle_desglose(detalle)?);
    }
    out.push_str("</sum1:Desglose>");
    tag(&mut out, "sum1:CuotaTotal", &render_amount(*cuota_total));
    tag(
        &mut out,
        "sum1:ImporteTotal",
        &render_amount(*importe_total),
    );
    out.push_str(&encadenamiento(record)?);
    out.push_str(&sistema_informatico(sif));
    tag(
        &mut out,
        "sum1:FechaHoraHusoGenRegistro",
        fecha_huso_gen.as_str(),
    );
    tag(&mut out, "sum1:TipoHuella", TIPO_HUELLA);
    tag(&mut out, "sum1:Huella", &record.huella);
    out.push_str("</sum1:RegistroAlta>");
    Ok(out)
}

/// No "not an Alta" arm here — the kind dispatch happened at
/// [`registro_alta`]'s door.
#[allow(clippy::too_many_lines)]
fn check_alta(
    ctx: &EmissionContext<'_>,
    obligado: &Obligado,
    issuer: &str,
    fecha: &crate::domain::chain::FechaExpedicion,
    cuota_total: Money,
    importe_total: Money,
) -> Result<(), SerializeError> {
    check_nif("IDFactura/IDEmisorFactura", issuer)?;
    check_nif("Cabecera/ObligadoEmision/NIF", &obligado.nif)?;
    if *issuer != obligado.nif {
        return Err(SerializeError::Field {
            field: "IDFactura/IDEmisorFactura",
            problem: String::from(
                "must be the configured obligado's NIF (AEAT 1108, §3.1.3.1) — the emitter's \
                 identity and the record's are one",
            ),
        });
    }
    // No gate needed: the kind carries the domain enum — an
    // off-vocabulary code is unrepresentable at every layer.
    let Some(descripcion) = ctx.descripcion_operacion else {
        return Err(SerializeError::Cardinality {
            element: "DescripcionOperacion",
            problem: String::from("required on every alta, missing from the emission context"),
        });
    };
    check_text("DescripcionOperacion", descripcion, 500)?;
    check_text("NombreRazonEmisor", &obligado.nombre_razon, 120)?;
    // DELIBERATE non-check: the totals are not cross-checked against the
    // desglose — AEAT only warns past ±10,00 (Validaciones §16–17), and
    // its own signed example declares 41.4 over cuotas summing 31.4.
    check_importe_sgn_12_2("CuotaTotal", cuota_total)?;
    check_importe_sgn_12_2("ImporteTotal", importe_total)?;
    if ctx.desglose.is_empty() || ctx.desglose.len() > 12 {
        return Err(SerializeError::Cardinality {
            element: "Desglose/DetalleDesglose",
            problem: format!("1..12 detalle lines required, got {}", ctx.desglose.len()),
        });
    }
    if let Some(ref_ext) = ctx.ref_externa {
        check_text("RefExterna", ref_ext, 60)?;
    }
    check_facturas(
        "FacturasRectificadas/IDFacturaRectificada",
        "IDFacturaRectificada/IDEmisorFactura",
        "IDFacturaRectificada/NumSerieFactura",
        ctx.facturas_rectificadas,
    )?;
    check_facturas(
        "FacturasSustituidas/IDFacturaSustituida",
        "IDFacturaSustituida/IDEmisorFactura",
        "IDFacturaSustituida/NumSerieFactura",
        ctx.facturas_sustituidas,
    )?;
    // Nota 1 dates the NIF-IVA by the operation.
    let operacion = ctx.fecha_operacion.as_ref().unwrap_or(fecha).ymd();
    for destinatario in ctx.destinatarios {
        check_destinatario(destinatario, &obligado.nif, operacion)?;
    }
    Ok(())
}

/// Whether `id` has the structure of a member state's NIF-IVA as AEAT
/// validates it (Validaciones §3.1.3.13, Nota 1): the uppercase country
/// prefix, then the number. Northern Ireland by the operation's date
/// (`FechaOperacion`, else `FechaExpedicionFactura`; AEAT 1254, 1255):
/// `GB` before 2021, `GB` or `XI` in January 2021, `XI` after.
pub(crate) fn is_nif_iva(id: &str, fecha: (i64, u32, u32)) -> bool {
    let (Some(prefix), Some(number)) = (id.get(..2), id.get(2..)) else {
        return false;
    };
    let len = number.len();
    let numeric = number.bytes().all(|b| b.is_ascii_digit());
    let alphanumeric = number
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    match prefix {
        "DE" | "EE" | "EL" | "PT" => numeric && len == 9,
        "AT" | "CY" => alphanumeric && len == 9,
        "BE" | "PL" | "SK" => numeric && len == 10,
        "CZ" => numeric && (8..=10).contains(&len),
        "HR" | "IT" | "LV" => numeric && len == 11,
        "DK" | "SI" | "FI" | "HU" | "LU" | "MT" => numeric && len == 8,
        "FR" => alphanumeric && len == 11,
        "NL" => alphanumeric && len == 12,
        "IE" => alphanumeric && matches!(len, 8 | 9),
        "LT" => numeric && matches!(len, 9 | 12),
        "SE" => numeric && len == 12,
        "BG" => numeric && matches!(len, 9 | 10),
        "RO" => numeric && (2..=10).contains(&len) && !number.starts_with('0'),
        "GB" | "XI" => {
            let admitted = if fecha < (2021, 1, 1) {
                prefix == "GB"
            } else {
                fecha <= (2021, 1, 31) || prefix == "XI"
            };
            admitted && alphanumeric && matches!(len, 5 | 9 | 12)
        }
        _ => false,
    }
}

/// `FacturasRectificadas` or `FacturasSustituidas`: at most 1000
/// `IDFacturaARType` (SI.xsd), each with an identified issuer
/// (Validaciones §3.1.3.4, §3.1.3.5).
fn check_facturas(
    element: &'static str,
    emisor: &'static str,
    num_serie: &'static str,
    facturas: &[FacturaId],
) -> Result<(), SerializeError> {
    if facturas.len() > 1000 {
        return Err(SerializeError::Cardinality {
            element,
            problem: format!("at most 1000 facturas, got {}", facturas.len()),
        });
    }
    for factura in facturas {
        check_nif(emisor, &factura.nif)?;
        check_num_serie(num_serie, &factura.num_serie)?;
    }
    Ok(())
}

/// One destinatario's syntax and identification — the rules AEAT applies
/// in every regime (§4.3.2 keeps NIF/IDOtro identification even bajo
/// requerimiento). The codes are AEAT's error list (`errores.properties`).
fn check_destinatario(
    destinatario: &crate::fiscal::IDDestinatario,
    obligado_nif: &str,
    fecha: (i64, u32, u32),
) -> Result<(), SerializeError> {
    check_text(
        "IDDestinatario/NombreRazon",
        &destinatario.nombre_razon,
        120,
    )?;
    let otro = match &destinatario.identificacion {
        IdentificacionDestinatario::Nif(nif) => {
            check_nif("IDDestinatario/NIF", nif)?;
            if nif == obligado_nif {
                return Err(SerializeError::Field {
                    field: "IDDestinatario/NIF",
                    problem: String::from(
                        "the destinatario is not the obligado itself (AEAT 1193)",
                    ),
                });
            }
            return Ok(());
        }
        IdentificacionDestinatario::Otro(otro) => otro,
    };
    let refuse = |field, problem: &str| {
        Err(SerializeError::Field {
            field,
            problem: problem.to_owned(),
        })
    };
    match &otro.codigo_pais {
        None if otro.id_type != IdOtroType::NifIva => {
            return refuse(
                "IDDestinatario/IDOtro/CodigoPais",
                "required unless IDType is 02 (NIF-IVA) (AEAT 1111, §3.1.3.13)",
            );
        }
        None => {}
        Some(pais) => {
            if CODIGOS_PAIS.binary_search(&pais.as_str()).is_err() {
                return refuse(
                    "IDDestinatario/IDOtro/CodigoPais",
                    "must be a CountryType2 code (SI.xsd: uppercase ISO 3166-1 alpha-2)",
                );
            }
            // A NIF-IVA names its state in its prefix; EL and XI are no
            // CountryType2 code, so those ride without CodigoPais.
            if otro.id_type == IdOtroType::NifIva && otro.id.get(..2) != Some(pais.as_str()) {
                return refuse(
                    "IDDestinatario/IDOtro/CodigoPais",
                    "a NIF-IVA's CodigoPais is its prefix — or omit it (AEAT 1122)",
                );
            }
        }
    }
    let spanish = otro.codigo_pais.as_deref() == Some("ES");
    if otro.id_type == IdOtroType::NoCensado && !spanish {
        return refuse(
            "IDDestinatario/IDOtro/CodigoPais",
            "IDType 07 (no censado) requires CodigoPais ES (§3.1.3.13)",
        );
    }
    if spanish && !matches!(otro.id_type, IdOtroType::Pasaporte | IdOtroType::NoCensado) {
        return refuse(
            "IDDestinatario/IDOtro/IDType",
            "a Spanish IDOtro is a passport (03) or a no-censado NIF (07) — a NIF rides \
             NIF (§3.1.3.13)",
        );
    }
    if otro.id_type == IdOtroType::NifIva && !is_nif_iva(&otro.id, fecha) {
        return refuse(
            "IDDestinatario/IDOtro/ID",
            "IDType 02 requires a member state's NIF-IVA (prefix + number, uppercase) \
             (§3.1.3.13, Nota 1)",
        );
    }
    if otro.id_type == IdOtroType::NoCensado && !is_persona_fisica_nif(&otro.id) {
        return refuse(
            "IDDestinatario/IDOtro/ID",
            "IDType 07 requires a natural person's NIF (DNI, NIE or K/L/M with its control \
             letter) (AEAT 1131)",
        );
    }
    check_text("IDDestinatario/IDOtro/ID", &otro.id, 20)
}

/// A natural person's NIF: a DNI (8 digits), a NIE (X/Y/Z standing for
/// 0/1/2, then 7 digits) or a K/L/M NIF (7 digits), each followed by
/// its control letter, the number modulo 23.
fn is_persona_fisica_nif(id: &str) -> bool {
    const CONTROL: &[u8; 23] = b"TRWAGMYFPDXBNJZSQVHLCKE";
    let bytes = id.as_bytes();
    if bytes.len() != 9 {
        return false;
    }
    let (lead, digits): (u32, _) = match bytes[0] {
        b'X' | b'K' | b'L' | b'M' => (0, &bytes[1..8]),
        b'Y' => (1, &bytes[1..8]),
        b'Z' => (2, &bytes[1..8]),
        _ => (0, &bytes[..8]),
    };
    if !digits.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let number = digits
        .iter()
        .fold(lead, |n, d| n * 10 + u32::from(d - b'0'));
    bytes[8] == CONTROL[(number % 23) as usize]
}

fn check_detalle(detalle: &DetalleDesglose) -> Result<(), SerializeError> {
    if detalle.calificacion.is_some() == detalle.operacion_exenta.is_some() {
        return Err(SerializeError::Cardinality {
            element: "DetalleDesglose",
            problem: String::from(
                "exactly one of CalificacionOperacion or OperacionExenta is required (the \
                 DetalleType choice)",
            ),
        });
    }
    for (field, rate) in [
        ("DetalleDesglose/TipoImpositivo", &detalle.tipo_impositivo),
        (
            "DetalleDesglose/TipoRecargoEquivalencia",
            &detalle.tipo_recargo_equivalencia,
        ),
    ] {
        if let Some(rate) = rate {
            if rate.as_decimal().is_sign_negative() {
                return Err(SerializeError::Field {
                    field,
                    problem: String::from("must be non-negative (Tipo2.2Type has no sign)"),
                });
            }
            check_tipo_2_2(field, *rate)?;
        }
    }
    check_importe_sgn_12_2(
        "DetalleDesglose/BaseImponibleOimporteNoSujeto",
        detalle.base_imponible,
    )?;
    if let Some(cuota) = &detalle.cuota_repercutida {
        check_importe_sgn_12_2("DetalleDesglose/CuotaRepercutida", *cuota)?;
    }
    if let Some(cuota) = &detalle.cuota_recargo_equivalencia {
        check_importe_sgn_12_2("DetalleDesglose/CuotaRecargoEquivalencia", *cuota)?;
    }
    Ok(())
}

fn detalle_desglose(detalle: &DetalleDesglose) -> Result<String, SerializeError> {
    check_detalle(detalle)?;
    let mut out = String::from("<sum1:DetalleDesglose>");
    if let Some(impuesto) = detalle.impuesto {
        tag(&mut out, "sum1:Impuesto", impuesto.wire());
    }
    if let Some(clave) = detalle.clave_regimen {
        tag(&mut out, "sum1:ClaveRegimen", clave.wire());
    }
    if let Some(calificacion) = detalle.calificacion {
        tag(&mut out, "sum1:CalificacionOperacion", calificacion.wire());
    }
    if let Some(exenta) = detalle.operacion_exenta {
        tag(&mut out, "sum1:OperacionExenta", exenta.wire());
    }
    if let Some(tipo) = &detalle.tipo_impositivo {
        tag(&mut out, "sum1:TipoImpositivo", &render_amount(*tipo));
    }
    tag(
        &mut out,
        "sum1:BaseImponibleOimporteNoSujeto",
        &render_amount(detalle.base_imponible),
    );
    if let Some(cuota) = &detalle.cuota_repercutida {
        tag(&mut out, "sum1:CuotaRepercutida", &render_amount(*cuota));
    }
    if let Some(tipo) = &detalle.tipo_recargo_equivalencia {
        tag(
            &mut out,
            "sum1:TipoRecargoEquivalencia",
            &render_amount(*tipo),
        );
    }
    if let Some(cuota) = &detalle.cuota_recargo_equivalencia {
        tag(
            &mut out,
            "sum1:CuotaRecargoEquivalencia",
            &render_amount(*cuota),
        );
    }
    out.push_str("</sum1:DetalleDesglose>");
    Ok(out)
}

/// The 5-field-huella record shape: no amounts ride an anulación.
pub(crate) fn registro_anulacion(
    record: &ChainRecord,
    ctx: &EmissionContext<'_>,
    obligado: &Obligado,
    sif: &SistemaInformaticoConfig,
) -> Result<String, SerializeError> {
    if ctx.rechazo_previo == Some(RechazoPrevio::NoRemitido) {
        return Err(SerializeError::Field {
            field: "RegistroAnulacion/RechazoPrevio",
            problem: String::from(
                "an anulación's RechazoPrevio is S or N (RechazoPrevioAnulacionType)",
            ),
        });
    }
    let ChainKind::Anulacion {
        issuer,
        serie,
        number,
        fecha_expedicion,
        fecha_huso_gen,
    } = &record.kind
    else {
        return Err(SerializeError::Field {
            field: "RegistroAnulacion",
            problem: String::from("record kind is not Anulacion"),
        });
    };
    check_nif("IDFactura/IDEmisorFacturaAnulada", issuer)?;
    check_nif("Cabecera/ObligadoEmision/NIF", &obligado.nif)?;
    if *issuer != obligado.nif {
        return Err(SerializeError::Field {
            field: "IDFactura/IDEmisorFacturaAnulada",
            problem: String::from("must be the configured obligado's NIF (§3.1.4.1)"),
        });
    }
    if let Some(ref_ext) = ctx.ref_externa {
        check_text("RefExterna", ref_ext, 60)?;
    }
    let num_serie = series::format(serie, *number);
    check_num_serie("IDFactura/NumSerieFacturaAnulada", &num_serie)?;

    let mut out = String::with_capacity(1024);
    out.push_str("<sum1:RegistroAnulacion xmlns:sum1=\"");
    out.push_str(NS_SUMINISTRO);
    out.push_str("\">");
    tag(&mut out, "sum1:IDVersion", ID_VERSION);
    out.push_str("<sum1:IDFactura>");
    tag(&mut out, "sum1:IDEmisorFacturaAnulada", issuer);
    tag(&mut out, "sum1:NumSerieFacturaAnulada", &num_serie);
    tag(
        &mut out,
        "sum1:FechaExpedicionFacturaAnulada",
        fecha_expedicion.as_str(),
    );
    out.push_str("</sum1:IDFactura>");
    if let Some(ref_ext) = ctx.ref_externa {
        tag(&mut out, "sum1:RefExterna", ref_ext);
    }
    if let Some(sin_previo) = ctx.sin_registro_previo {
        tag(&mut out, "sum1:SinRegistroPrevio", sin_previo.wire());
    }
    if let Some(rechazo) = ctx.rechazo_previo {
        tag(&mut out, "sum1:RechazoPrevio", rechazo.wire());
    }
    out.push_str(&encadenamiento(record)?);
    out.push_str(&sistema_informatico(sif));
    tag(
        &mut out,
        "sum1:FechaHoraHusoGenRegistro",
        fecha_huso_gen.as_str(),
    );
    tag(&mut out, "sum1:TipoHuella", TIPO_HUELLA);
    tag(&mut out, "sum1:Huella", &record.huella);
    out.push_str("</sum1:RegistroAnulacion>");
    Ok(out)
}

/// The event record's SIGNING UNIT (FS §6.b: the signature goes INSIDE
/// `Evento`; [`registro_evento`] embeds the signed node). PUBLIC law (HS
/// §3.c/§5.c): the event's own hash rides `HuellaEvento`; chaining rides
/// `PrimerEvento=S` / the previous event's stored hash. Routing quirk:
/// `IdSistemaInformatico` sits OUTSIDE `SistemaInformatico`.
/// INTERPRETATION (no public event XSD): the element names/order are
/// data-diff-correctable when AEAT publishes the schema.
///
/// # Errors
/// [`SerializeError`] on simple-type violations.
pub fn evento_node(
    record: &ChainRecord,
    ctx: &EmissionContext<'_>,
) -> Result<String, SerializeError> {
    let ChainKind::Evento {
        event,
        fecha_huso_gen_evento,
    } = &record.kind
    else {
        return Err(SerializeError::Field {
            field: "Evento",
            problem: String::from("record kind is not Evento"),
        });
    };
    if event.nif.is_empty() {
        check_text("Evento/IDOtro/ID", &event.id, 20)?;
    } else {
        check_nif("Evento/SistemaInformatico/NIF", &event.nif)?;
    }
    check_id_sistema_informatico("Evento/IdSistemaInformatico", &event.id_sistema_informatico)?;
    check_text("Evento/SistemaInformatico/Version", &event.version, 50)?;
    check_text(
        "Evento/SistemaInformatico/NumeroInstalacion",
        &event.numero_instalacion,
        100,
    )?;
    check_text("Evento/TipoEvento", &event.tipo_evento, 100)?;
    check_nif("Evento/ObligadoEmision/NIF", &event.nif_obligado)?;
    if let Some(motivo) = ctx.motivo_evento {
        check_text("Evento/MotivoAnomalia", motivo, 500)?;
    }

    let mut out = String::with_capacity(1024);
    out.push_str("<sum1:Evento xmlns:sum1=\"");
    out.push_str(NS_SUMINISTRO);
    out.push_str("\">");
    out.push_str("<sum1:ObligadoEmision>");
    tag(&mut out, "sum1:NIF", &event.nif_obligado);
    out.push_str("</sum1:ObligadoEmision>");
    tag(&mut out, "sum1:TipoEvento", &event.tipo_evento);
    if let Some(motivo) = ctx.motivo_evento {
        tag(&mut out, "sum1:MotivoAnomalia", motivo);
    }
    // HS §3.c: IdSistemaInformatico is a SIBLING of the
    // SistemaInformatico block, not a child.
    tag(
        &mut out,
        "sum1:IdSistemaInformatico",
        &event.id_sistema_informatico,
    );
    out.push_str("<sum1:SistemaInformatico>");
    if event.nif.is_empty() {
        // IDOtroType's REQUIRED IDType is INTENTIONALLY unrendered (no
        // event XSD is public) — flagged, not silently missing.
        out.push_str("<sum1:IDOtro>");
        tag(&mut out, "sum1:ID", &event.id);
        out.push_str("</sum1:IDOtro>");
    } else {
        tag(&mut out, "sum1:NIF", &event.nif);
    }
    tag(&mut out, "sum1:Version", &event.version);
    tag(
        &mut out,
        "sum1:NumeroInstalacion",
        &event.numero_instalacion,
    );
    out.push_str("</sum1:SistemaInformatico>");
    tag(
        &mut out,
        "sum1:FechaHoraHusoGenEvento",
        fecha_huso_gen_evento.as_str(),
    );
    tag(&mut out, "sum1:TipoHuella", TIPO_HUELLA);
    tag(&mut out, "sum1:HuellaEvento", &record.huella);
    out.push_str("<sum1:Encadenamiento>");
    match &record.prev_evento_huella {
        None => tag(&mut out, "sum1:PrimerEvento", "S"),
        Some(prev_huella) => {
            out.push_str("<sum1:EventoAnterior>");
            tag(&mut out, "sum1:HuellaEvento", prev_huella);
            out.push_str("</sum1:EventoAnterior>");
        }
    }
    out.push_str("</sum1:Encadenamiento>");
    out.push_str("</sum1:Evento>");
    Ok(out)
}

/// Embeds the signed `Evento` verbatim — its own `xmlns:sum1` keeps it
/// digest-stable, the same embedding rule as a signed record inside the
/// envelope.
#[must_use]
pub fn registro_evento(signed_evento: &str) -> String {
    let mut out = String::with_capacity(signed_evento.len() + 96);
    out.push_str("<sum1:RegistroEvento xmlns:sum1=\"");
    out.push_str(NS_SUMINISTRO);
    out.push_str("\">");
    tag(&mut out, "sum1:IDVersion", ID_VERSION);
    out.push_str(signed_evento);
    out.push_str("</sum1:RegistroEvento>");
    out
}

/// One record's unsigned node. `modality` picks AEAT's law: remission
/// refuses every business error AEAT would reject; bajo requerimiento
/// AEAT admits them (Validaciones §4.3.2), so only the schema, the
/// identification rules and the chain's own invariants apply.
///
/// # Errors
/// [`SerializeError`] per the record's kind.
pub fn record_node(
    record: &ChainRecord,
    ctx: &EmissionContext<'_>,
    obligado: &Obligado,
    sif: &SistemaInformaticoConfig,
    modality: Modality,
) -> Result<String, SerializeError> {
    match &record.kind {
        ChainKind::Alta { .. } => registro_alta(record, ctx, obligado, sif, modality),
        ChainKind::Anulacion { .. } => registro_anulacion(record, ctx, obligado, sif),
        ChainKind::Evento { .. } => Err(SerializeError::Field {
            field: "record_node",
            problem: String::from(
                "evento records serialize through evento_node + registro_evento (FS §6.b \
                 signature placement inside Evento), not record_node",
            ),
        }),
    }
}

/// Remission is always voluntary (`Incidencia=S` on outage records);
/// conservation remits only bajo requerimiento (`FinRequerimiento=S` on
/// the last batch).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CabeceraRemision<'a> {
    Voluntaria { incidencia: bool },
    Requerimiento { referencia: &'a str, fin: bool },
}

/// One whole envío (SW §6): the Cabecera — `ObligadoEmision`, the
/// optional `Representante`, the remission block, in SI.xsd sequence —
/// then each signed record in its own `RegistroFactura`, embedded
/// verbatim.
///
/// # Errors
/// [`SerializeError::Cardinality`] when empty or over the 1000-record
/// envío limit.
pub fn reg_factu_document(
    obligado: &Obligado,
    representante: Option<&Obligado>,
    remision: &CabeceraRemision<'_>,
    signed_records: &[String],
) -> Result<String, SerializeError> {
    if signed_records.is_empty() || signed_records.len() > 1000 {
        return Err(SerializeError::Cardinality {
            element: "RegistroFactura",
            problem: format!(
                "one envío carries 1..1000 records, got {}",
                signed_records.len()
            ),
        });
    }
    let total: usize = signed_records.iter().map(String::len).sum();
    let mut out = String::with_capacity(total + 512);
    out.push('<');
    out.push_str(P_LR);
    out.push_str(":RegFactuSistemaFacturacion xmlns:sumLR=\"");
    out.push_str(NS_LR);
    out.push_str("\" xmlns:sum1=\"");
    out.push_str(NS_SUMINISTRO);
    out.push_str("\">");
    out.push_str("<sumLR:Cabecera>");
    out.push_str("<sum1:ObligadoEmision>");
    tag(&mut out, "sum1:NombreRazon", &obligado.nombre_razon);
    tag(&mut out, "sum1:NIF", &obligado.nif);
    out.push_str("</sum1:ObligadoEmision>");
    if let Some(representante) = representante {
        out.push_str("<sum1:Representante>");
        tag(&mut out, "sum1:NombreRazon", &representante.nombre_razon);
        tag(&mut out, "sum1:NIF", &representante.nif);
        out.push_str("</sum1:Representante>");
    }
    match remision {
        CabeceraRemision::Voluntaria { incidencia } => {
            if *incidencia {
                out.push_str("<sum1:RemisionVoluntaria>");
                tag(&mut out, "sum1:Incidencia", "S");
                out.push_str("</sum1:RemisionVoluntaria>");
            } else {
                out.push_str("<sum1:RemisionVoluntaria/>");
            }
        }
        CabeceraRemision::Requerimiento { referencia, fin } => {
            out.push_str("<sum1:RemisionRequerimiento>");
            tag(&mut out, "sum1:RefRequerimiento", referencia);
            if *fin {
                tag(&mut out, "sum1:FinRequerimiento", "S");
            }
            out.push_str("</sum1:RemisionRequerimiento>");
        }
    }
    out.push_str("</sumLR:Cabecera>");
    for signed_record in signed_records {
        out.push_str("<sumLR:RegistroFactura>");
        out.push_str(signed_record);
        out.push_str("</sumLR:RegistroFactura>");
    }
    out.push_str("</sumLR:RegFactuSistemaFacturacion>");
    Ok(out)
}

/// SOAP 1.1 per the `sfVerifactu` binding: `soapAction` is empty — the
/// operation name travels in the body element.
#[must_use]
pub fn soap_envelope(body_document: &str) -> String {
    let mut out = String::with_capacity(body_document.len() + 160);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    out.push('<');
    out.push_str(P_ENV);
    out.push_str(":Envelope xmlns:soapenv=\"");
    out.push_str(NS_SOAP_ENV);
    out.push_str("\">");
    out.push_str("<soapenv:Body>");
    out.push_str(body_document);
    out.push_str("</soapenv:Body>");
    out.push_str("</soapenv:Envelope>");
    out
}

// The name-tree scanner — prefix-agnostic and entity-decoding, exactly
// enough for AEAT-shaped documents, no more.

/// Matched by LOCAL name only — not a general XML processor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tree {
    pub local: String,
    pub text: String,
    pub children: Vec<Tree>,
}

impl Tree {
    pub(crate) fn child(&self, local: &str) -> Option<&Tree> {
        self.children.iter().find(|node| node.local == local)
    }

    pub(crate) fn child_text(&self, local: &str) -> Option<String> {
        self.child(local).map(|node| node.text.clone())
    }
}

/// XML 1.0's `Char` production: `#x9 | #xA | #xD | [#x20-#xD7FF] |
/// [#xE000-#xFFFD] | [#x10000-#x10FFFF]`. `&#0;` parses as a number but
/// is not XML — references must denote a legal `Char`.
fn is_char_code(code: u32) -> bool {
    matches!(
        code,
        0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x1_0000..=0x10_FFFF
    )
}

/// A numeric reference outside `Char` is never decoded —
/// `char::from_u32` alone would admit the NUL.
fn decode_entities(input: &str) -> Result<String, String> {
    if !input.contains('&') {
        return Ok(input.to_owned());
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let code = if let Some(hex) = entity.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    entity
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                };
                match code {
                    Some(code) if is_char_code(code) => char::from_u32(code),
                    Some(_) => {
                        return Err(format!(
                            "character reference &{entity}; is not a legal XML 1.0 character"
                        ))
                    }
                    None => None,
                }
            }
        };
        match decoded {
            Some(ch) => out.push(ch),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn attach(stack: &mut [Tree], root: &mut Option<Tree>, node: Tree) -> Result<(), String> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(node);
        return Ok(());
    }
    if root.is_some() {
        return Err(String::from("multiple root elements"));
    }
    *root = Some(node);
    Ok(())
}

/// Parses one XML document into a [`Tree`]; a leading UTF-8 BOM is
/// stripped (real interop: AEAT-side encoders emit one).
pub(crate) fn parse_tree(xml: &str) -> Result<Tree, String> {
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let bytes = xml.as_bytes();
    let mut pos = 0;
    let mut stack: Vec<Tree> = Vec::new();
    let mut root: Option<Tree> = None;

    while pos < bytes.len() {
        if bytes[pos] != b'<' {
            let end = xml[pos..]
                .find('<')
                .map_or(xml.len(), |offset| pos + offset);
            let chunk = &xml[pos..end];
            match stack.last_mut() {
                // Decode per text chunk at push time so adjacent raw
                // CDATA is never decoded.
                Some(top) => top.text.push_str(&decode_entities(chunk)?),
                None if !chunk.trim().is_empty() => {
                    return Err(String::from("text outside the document root"));
                }
                None => {}
            }
            pos = end;
            continue;
        }
        if xml[pos..].starts_with("<!--") {
            // Comments may contain '>' — find the real terminator.
            let Some(close) = xml[pos..].find("-->") else {
                return Err(String::from("unterminated comment"));
            };
            pos += close + 3;
            continue;
        }
        if xml[pos..].starts_with("<![CDATA[") {
            let content_start = pos + "<![CDATA[".len();
            let Some(close) = xml[content_start..].find("]]>") else {
                return Err(String::from("unterminated CDATA section"));
            };
            let content = &xml[content_start..content_start + close];
            match stack.last_mut() {
                Some(top) => top.text.push_str(content),
                None => return Err(String::from("CDATA outside the document root")),
            }
            pos = content_start + close + "]]>".len();
            continue;
        }
        let Some((tag_end, self_closing)) = find_tag_end(xml, pos) else {
            return Err(String::from("unterminated tag"));
        };
        let raw = &xml[pos + 1..tag_end];
        pos = tag_end + 1;
        if raw.starts_with('?') {
            continue;
        }
        if raw.starts_with('!') {
            return Err(String::from("DTD declaration rejected"));
        }
        let local_of = |name: &str| name.rsplit(':').next().unwrap_or(name).to_owned();
        if let Some(name) = raw.strip_prefix('/') {
            let name = name.trim();
            let node = stack
                .pop()
                .ok_or_else(|| format!("closing tag </{name}> with no open element"))?;
            if local_of(name) != node.local {
                return Err(format!(
                    "mismatched closing tag </{name}> for <{}>",
                    node.local
                ));
            }
            attach(&mut stack, &mut root, node)?;
            continue;
        }
        let name = raw
            .split(|ch: char| ch.is_whitespace() || ch == '=' || ch == '/')
            .next()
            .unwrap_or("");
        if name.is_empty() {
            return Err(String::from("empty tag name"));
        }
        if self_closing {
            let node = Tree {
                local: local_of(name),
                text: String::new(),
                children: Vec::new(),
            };
            attach(&mut stack, &mut root, node)?;
            continue;
        }
        if stack.len() >= MAX_ELEMENT_DEPTH {
            return Err(format!(
                "element <{}> nests deeper than the contract cap {} — off-contract shape",
                local_of(name),
                MAX_ELEMENT_DEPTH
            ));
        }
        stack.push(Tree {
            local: local_of(name),
            text: String::new(),
            children: Vec::new(),
        });
    }
    if !stack.is_empty() {
        return Err(format!("unclosed element <{}>", stack[0].local));
    }
    root.ok_or_else(|| String::from("no root element"))
}

fn find_tag_end(xml: &str, start: usize) -> Option<(usize, bool)> {
    let bytes = xml.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = start + 1;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => {
                    let self_closing = index > start + 1 && bytes[index - 1] == b'/';
                    return Some((index, self_closing));
                }
                _ => {}
            },
        }
        index += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use proptest::prelude::Strategy as _;

    use super::{
        check_facturas, check_nif, check_text, escape_text, parse_tree, registro_alta,
        EmissionContext, FacturaId, Tree,
    };
    use crate::fiscal::tests_support::{iva_super, obligado, primer_alta_record, sif};
    use crate::fiscal::Modality;

    #[test]
    fn a_list_of_facturas_holds_up_to_a_thousand() {
        let factura = FacturaId {
            nif: String::from("B12345678"),
            num_serie: String::from("T00000041"),
            fecha_expedicion: crate::FechaExpedicion::parse("03-02-2025").expect("a real date"),
        };
        let check = |many| check_facturas("list", "nif", "num", &vec![factura.clone(); many]);
        assert_eq!(check(1000), Ok(()));
        assert!(check(1001).is_err());
    }

    /// No live bench leg exercises escaping.
    #[test]
    fn special_characters_escape_into_the_record_bytes() {
        let desglose = [iva_super()];
        let ctx = EmissionContext {
            descripcion_operacion: Some("Venta & devolución <2 uds> al contado"),
            desglose: &desglose,
            ..EmissionContext::default()
        };
        let node = registro_alta(
            &primer_alta_record(),
            &ctx,
            &obligado(),
            &sif(),
            Modality::Remission,
        )
        .expect("serializes");
        assert!(
            node.contains(
                "<sum1:DescripcionOperacion>Venta &amp; devolución &lt;2 uds&gt; al contado\
                           </sum1:DescripcionOperacion>"
            ),
            "escaped bytes must appear verbatim: {node}"
        );
        assert!(!node.contains("<2 uds>"), "raw \'<\' must never appear");
    }

    fn find<'a>(tree: &'a Tree, local: &str) -> Option<&'a Tree> {
        if tree.local == local {
            return Some(tree);
        }
        tree.children.iter().find_map(|child| find(child, local))
    }

    /// The independent oracle: a conformant XML 1.0 parser's reading of
    /// `text` escaped as element content — `None` when it refuses.
    fn conformant_reading(text: &str) -> Option<String> {
        let document = format!("<a>{}</a>", escape_text(text));
        let parsed = uppsala::parse(&document).ok()?;
        let root = parsed.document_element()?;
        Some(parsed.text_content_deep(root))
    }

    /// One `Char` law, three readers: what [`check_text`] admits is
    /// exactly what a conformant XML 1.0 parser accepts, and both it and
    /// our own [`parse_tree`] read the escaped bytes back verbatim.
    fn assert_char_law(text: &str) {
        let admitted = check_text("Field", text, usize::MAX).is_ok();
        let conformant = conformant_reading(text);
        assert_eq!(
            admitted,
            conformant.is_some(),
            "check_text and XML 1.0 disagree on {text:?}"
        );
        if admitted {
            assert_eq!(conformant.as_deref(), Some(text), "conformant read-back");
            let ours = parse_tree(&format!("<a>{}</a>", escape_text(text))).expect("ours parses");
            assert_eq!(ours.text, text, "parse_tree read-back");
        }
        let reference = format!(
            "<a>&#x{:X};</a>",
            text.chars().next().map_or(0x41, u32::from)
        );
        assert_eq!(
            parse_tree(&reference).is_ok(),
            uppsala::parse(&reference).is_ok(),
            "character-reference decoding disagrees with XML 1.0 on {reference}"
        );
    }

    /// Every edge of every `Char` range (U+1F338 is the emoji a client's
    /// name once carried into a refused record).
    #[test]
    fn the_char_law_agrees_with_xml_1_0_at_every_range_edge() {
        let edges = (0..=0x20)
            .chain([
                0x7F, 0x80, 0x85, 0xD7FF, 0xE000, 0xFEFF, 0xFFFD, 0xFFFE, 0xFFFF,
            ])
            .chain([0x1_0000, 0x1_F338, 0xF_FFFF, 0x10_0000, 0x10_FFFF]);
        for code in edges {
            let ch = char::from_u32(code).expect("scalar value");
            assert_char_law(&format!("a{ch}b"));
        }
    }

    const NIF_FIELD: &str = "IDDestinatario/NIF";

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(512))]

        #[test]
        fn the_char_law_agrees_with_xml_1_0_on_arbitrary_text(
            text in proptest::collection::vec(proptest::char::any(), 0..24)
                .prop_map(|chars| chars.into_iter().collect::<String>()),
        ) {
            assert_char_law(&text);
        }

        /// A refused NIF never reaches its error's text, NIF-shaped or
        /// arbitrary. An input the fixed message already holds proves
        /// nothing, so the generator leaves it out.
        #[test]
        fn a_refused_nif_never_reaches_the_error_text(
            nif in proptest::prop_oneof![
                "[A-Z0-9 .-]{3,12}",
                proptest::collection::vec(proptest::char::any(), 3..24)
                    .prop_map(|chars| chars.into_iter().collect::<String>()),
            ]
            .prop_filter("a refused NIF the fixed message does not hold", |nif| {
                let fixed = check_nif(NIF_FIELD, "").expect_err("empty").to_string();
                check_nif(NIF_FIELD, nif).is_err() && !fixed.contains(nif.as_str())
            }),
        ) {
            let error = check_nif(NIF_FIELD, &nif).expect_err("refused").to_string();
            proptest::prop_assert!(!error.contains(&nif), "{error}");
        }
    }

    /// AEAT's own edge (pruebas 2026-10-11): 499 chars plus one emoji is
    /// 500 chars but 501 UTF-16 units — refused, where the same text
    /// with the emoji swapped for a BMP character is admitted.
    #[test]
    fn max_length_counts_utf16_units_as_aeat_does() {
        let at_limit = format!("{}🌸", "a".repeat(499));
        assert_eq!(at_limit.chars().count(), 500);
        assert!(check_text("DescripcionOperacion", &at_limit, 500).is_err());
        let bmp = format!("{}€", "a".repeat(499));
        assert!(check_text("DescripcionOperacion", &bmp, 500).is_ok());
        let fits = format!("{}🌸", "a".repeat(498));
        assert!(check_text("DescripcionOperacion", &fits, 500).is_ok());
    }

    /// Nota 1's NIF-IVA structures, on both edges, and the Brexit dates.
    #[test]
    fn nif_iva_structures_per_member_state() {
        use super::is_nif_iva;
        let today = (2026, 10, 11);
        for admitted in [
            "DE123456789",
            "FR1A345678901",
            "NL123456789B01",
            "RO12",
            "IE1234567X",
            "XI123456789",
            "CZ12345678",
        ] {
            assert!(is_nif_iva(admitted, today), "{admitted}");
        }
        for refused in [
            "DE12345678",
            "de123456789",
            "FR1a345678901",
            "RO012",
            "ES12345678Z",
            "GB123456789",
            "PT12345678X",
            "X",
        ] {
            assert!(!is_nif_iva(refused, today), "{refused}");
        }
        assert!(is_nif_iva("GB123456789", (2020, 12, 31)));
        assert!(!is_nif_iva("XI123456789", (2020, 12, 31)));
        assert!(is_nif_iva("GB123456789", (2021, 1, 15)));
    }

    /// Nota 1 dates the UK prefix by the operation, `FechaOperacion`
    /// else the factura's date (AEAT 1254, 1255), in every regime.
    #[test]
    fn the_nif_iva_reads_the_operation_date() {
        use crate::domain::chain::FechaExpedicion;
        use crate::fiscal::{IDDestinatario, IdOtro, IdOtroType, IdentificacionDestinatario};
        let desglose = [iva_super()];
        let admitted = |id: &str, operacion: Option<&str>| {
            let destinatarios = [IDDestinatario {
                nombre_razon: String::from("CLIENT LTD"),
                identificacion: IdentificacionDestinatario::Otro(IdOtro {
                    codigo_pais: None,
                    id_type: IdOtroType::NifIva,
                    id: id.to_owned(),
                }),
            }];
            let ctx = EmissionContext {
                descripcion_operacion: Some("venta"),
                desglose: &desglose,
                destinatarios: &destinatarios,
                fecha_operacion: operacion
                    .map(|fecha| FechaExpedicion::parse(fecha).expect("a date")),
                ..EmissionContext::default()
            };
            let record = primer_alta_record();
            registro_alta(&record, &ctx, &obligado(), &sif(), Modality::Conservation).is_ok()
        };
        // The factura is dated 03-02-2025.
        assert!(admitted("XI123456789", None));
        assert!(!admitted("GB123456789", None));
        assert!(admitted("GB123456789", Some("31-12-2020")));
        assert!(!admitted("XI123456789", Some("31-12-2020")));
    }

    /// AEAT's identification codes, each on both edges.
    #[test]
    fn destinatario_identification_per_aeat_error_list() {
        use super::check_destinatario;
        use crate::fiscal::{IDDestinatario, IdOtro, IdOtroType, IdentificacionDestinatario};
        let today = (2026, 10, 11);
        let check = |identificacion| {
            check_destinatario(
                &IDDestinatario {
                    nombre_razon: String::from("CLIENTE"),
                    identificacion,
                },
                "B12345678",
                today,
            )
            .map_err(|error| error.to_string())
        };
        let nif = |nif: &str| IdentificacionDestinatario::Nif(nif.to_owned());
        let otro = |id_type, pais: Option<&str>, id: &str| {
            IdentificacionDestinatario::Otro(IdOtro {
                codigo_pais: pais.map(str::to_owned),
                id_type,
                id: id.to_owned(),
            })
        };
        let refused = |result: Result<(), String>, code: &str| {
            let error = result.expect_err("refused");
            assert!(error.contains(code), "cites {code}: {error}");
        };
        // 1193: never the obligado itself.
        assert_eq!(check(nif("B87654321")), Ok(()));
        refused(check(nif("B12345678")), "1193");
        // 1111: CodigoPais is required unless NIF-IVA.
        assert_eq!(check(otro(IdOtroType::NifIva, None, "DE123456789")), Ok(()));
        assert_eq!(
            check(otro(IdOtroType::Pasaporte, Some("FR"), "12AB34567")),
            Ok(())
        );
        refused(
            check(otro(IdOtroType::Pasaporte, None, "12AB34567")),
            "1111",
        );
        // 1122: a NIF-IVA's CodigoPais is its prefix.
        assert_eq!(
            check(otro(IdOtroType::NifIva, Some("DE"), "DE123456789")),
            Ok(())
        );
        refused(
            check(otro(IdOtroType::NifIva, Some("FR"), "DE123456789")),
            "1122",
        );
        // 1131: a no-censado is a natural person's NIF, control letter
        // included (12345678 mod 23 = 14, Z; X1234567 → L).
        for admitted in ["12345678Z", "X1234567L", "Y1234567X", "K1234567L"] {
            assert_eq!(
                check(otro(IdOtroType::NoCensado, Some("ES"), admitted)),
                Ok(()),
                "{admitted}"
            );
        }
        for refused_id in ["12345678A", "B12345678", "1234567Z", "X123456AL"] {
            refused(
                check(otro(IdOtroType::NoCensado, Some("ES"), refused_id)),
                "1131",
            );
        }
    }

    /// The serializer's text reaches the record verbatim: a description
    /// carrying markup, a CR and a supplementary-plane character reads
    /// back unchanged from the serialized `RegistroAlta`.
    #[test]
    fn record_text_round_trips_through_the_serializer() {
        let descripcion = "Floristería 🌸 & <rosas>\r\n\u{10_FFFF}";
        let desglose = [iva_super()];
        let ctx = EmissionContext {
            descripcion_operacion: Some(descripcion),
            desglose: &desglose,
            ..EmissionContext::default()
        };
        let node = registro_alta(
            &primer_alta_record(),
            &ctx,
            &obligado(),
            &sif(),
            Modality::Remission,
        )
        .expect("serializes");
        let tree = parse_tree(&node).expect("reads back");
        let read = find(&tree, "DescripcionOperacion").expect("element present");
        assert_eq!(read.text, descripcion);
    }
}
