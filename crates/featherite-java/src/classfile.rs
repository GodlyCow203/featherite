//! Reads the parts of a .class file that matter to an IDE: names, types and
//! flags. Method bodies are skipped.

pub const PUBLIC: u16 = 0x0001;
pub const PRIVATE: u16 = 0x0002;
pub const PROTECTED: u16 = 0x0004;
pub const STATIC: u16 = 0x0008;
pub const FINAL: u16 = 0x0010;
pub const VARARGS: u16 = 0x0080;
pub const INTERFACE: u16 = 0x0200;
pub const ABSTRACT: u16 = 0x0400;
pub const SYNTHETIC: u16 = 0x1000;
pub const ANNOTATION: u16 = 0x2000;
pub const ENUM: u16 = 0x4000;

/// Not a flag of the JVM: the method is marked with some `@Nullable`.
pub const NULLABLE: u16 = 0x8000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassFile {
    /// Internal name, such as `java/util/Map$Entry`.
    pub name: String,
    pub super_name: Option<String>,
    pub interfaces: Vec<String>,
    pub flags: u16,
    /// Generic signature, if the class has one.
    pub signature: Option<String>,
    pub deprecated: bool,
    /// The only classes that may extend a sealed one.
    pub permits: Vec<String>,
    pub fields: Vec<Member>,
    pub methods: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub descriptor: String,
    pub signature: Option<String>,
    pub flags: u16,
    pub deprecated: bool,
    /// Parameter names, when the compiler recorded them.
    pub params: Vec<String>,
    /// Internal names of the exceptions it declares.
    pub throws: Vec<String>,
}

impl ClassFile {
    /// None if the bytes are not a valid class file.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader { bytes, at: 0 };
        if r.u32()? != 0xCAFE_BABE {
            return None;
        }
        r.skip(4)?;
        let pool = Pool::read(&mut r)?;
        let access = r.u16()?;
        let name = pool.class(r.u16()?)?;
        let super_name = pool.class(r.u16()?);
        let interfaces =
            (0..r.u16()?).map(|_| pool.class(r.u16()?)).collect::<Option<Vec<_>>>()?;
        let fields = read_members(&mut r, &pool)?;
        let methods = read_members(&mut r, &pool)?;

        let mut class = Self {
            name,
            super_name,
            interfaces,
            flags: access,
            signature: None,
            deprecated: false,
            permits: Vec::new(),
            fields,
            methods,
        };
        each_attribute(&mut r, &pool, |attribute, mut data| {
            match attribute {
                "Signature" => class.signature = pool.utf8(data.u16()?),
                "Deprecated" => class.deprecated = true,
                "PermittedSubclasses" => {
                    for _ in 0..data.u16()? {
                        class.permits.extend(pool.class(data.u16()?));
                    }
                }
                // Nested classes keep their real visibility here.
                "InnerClasses" => {
                    for _ in 0..data.u16()? {
                        let inner = pool.class(data.u16()?);
                        data.skip(4)?;
                        let flags = data.u16()?;
                        if inner.as_ref() == Some(&class.name) {
                            class.flags = flags;
                        }
                    }
                }
                _ => {}
            }
            Some(())
        })?;
        Some(class)
    }
}

fn read_members(r: &mut Reader, pool: &Pool) -> Option<Vec<Member>> {
    let count = r.u16()?;
    let mut members = Vec::with_capacity(count.into());
    for _ in 0..count {
        let flags = r.u16()?;
        let mut m = Member {
            flags,
            name: pool.utf8(r.u16()?)?,
            descriptor: pool.utf8(r.u16()?)?,
            signature: None,
            deprecated: false,
            params: Vec::new(),
            throws: Vec::new(),
        };
        let mut locals = Vec::new();
        each_attribute(r, pool, |attribute, mut data| {
            match attribute {
                "Signature" => m.signature = pool.utf8(data.u16()?),
                "Deprecated" => m.deprecated = true,
                "Exceptions" => {
                    for _ in 0..data.u16()? {
                        m.throws.extend(pool.class(data.u16()?));
                    }
                }
                "MethodParameters" => {
                    for _ in 0..data.u8()? {
                        let name = pool.utf8(data.u16()?);
                        let hidden = data.u16()? & (SYNTHETIC | 0x8000) != 0;
                        if let Some(name) = name.filter(|_| !hidden) {
                            m.params.push(name);
                        }
                    }
                }
                "RuntimeVisibleAnnotations" | "RuntimeInvisibleAnnotations" => {
                    for _ in 0..data.u16()? {
                        if read_annotation(&mut data, pool)?.ends_with("/Nullable;") {
                            m.flags |= NULLABLE;
                        }
                    }
                }
                "RuntimeVisibleTypeAnnotations" | "RuntimeInvisibleTypeAnnotations" => {
                    // Other targets have other shapes, and the returned type
                    // is usually the only one. So stop at the first other one.
                    const RETURNED: u8 = 0x14;
                    for _ in 0..data.u16()? {
                        if data.u8()? != RETURNED {
                            break;
                        }
                        let path = data.u8()? as usize;
                        data.skip(path * 2)?;
                        let name = read_annotation(&mut data, pool)?;
                        if path == 0 && name.ends_with("/Nullable;") {
                            m.flags |= NULLABLE;
                        }
                    }
                }
                "Code" => {
                    data.skip(4)?;
                    let code = data.u32()? as usize;
                    data.skip(code)?;
                    let handlers = data.u16()? as usize;
                    data.skip(handlers * 8)?;
                    each_attribute(&mut data, pool, |attribute, mut data| {
                        if attribute == "LocalVariableTable" {
                            for _ in 0..data.u16()? {
                                data.skip(4)?;
                                let name = pool.utf8(data.u16()?)?;
                                data.skip(2)?;
                                locals.push((data.u16()?, name));
                            }
                        }
                        Some(())
                    })?;
                }
                _ => {}
            }
            Some(())
        })?;
        if m.params.is_empty() {
            m.params = params_from_locals(&m, &locals).unwrap_or_default();
        }
        if m.flags & SYNTHETIC == 0 {
            members.push(m);
        }
    }
    Some(members)
}

/// Reads one annotation and returns its type, such as `La/b/Nullable;`.
fn read_annotation(r: &mut Reader, pool: &Pool) -> Option<String> {
    let name = pool.utf8(r.u16()?)?;
    for _ in 0..r.u16()? {
        r.skip(2)?;
        skip_element(r, pool)?;
    }
    Some(name)
}

fn skip_element(r: &mut Reader, pool: &Pool) -> Option<()> {
    match r.u8()? {
        b'e' => r.skip(4),
        b'@' => read_annotation(r, pool).map(|_| ()),
        b'[' => {
            for _ in 0..r.u16()? {
                skip_element(r, pool)?;
            }
            Some(())
        }
        _ => r.skip(2),
    }
}

/// Debug info lists parameters as the first local variable slots.
fn params_from_locals(m: &Member, locals: &[(u16, String)]) -> Option<Vec<String>> {
    let mut slot = u16::from(m.flags & STATIC == 0);
    let mut names = Vec::new();
    let mut rest = m.descriptor.strip_prefix('(')?;
    while !rest.starts_with(')') {
        names.push(locals.iter().find(|l| l.0 == slot)?.1.clone());
        slot += if rest.starts_with(['J', 'D']) { 2 } else { 1 };
        let base = rest.trim_start_matches('[');
        rest = if base.starts_with('L') { &base[base.find(';')? + 1..] } else { base.get(1..)? };
    }
    Some(names)
}

fn each_attribute(
    r: &mut Reader,
    pool: &Pool,
    mut f: impl FnMut(&str, Reader) -> Option<()>,
) -> Option<()> {
    for _ in 0..r.u16()? {
        let name = pool.utf8(r.u16()?)?;
        let len = r.u32()? as usize;
        let data = r.take(len)?;
        f(&name, Reader { bytes: data, at: 0 })?;
    }
    Some(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let part = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(part)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[derive(Clone, Copy)]
enum Constant<'a> {
    Utf8(&'a [u8]),
    Class(u16),
    Other,
}

struct Pool<'a>(Vec<Constant<'a>>);

impl<'a> Pool<'a> {
    fn read(r: &mut Reader<'a>) -> Option<Self> {
        let count = r.u16()? as usize;
        let mut pool = Vec::with_capacity(count);
        pool.push(Constant::Other);
        while pool.len() < count {
            let tag = r.u8()?;
            let constant = match tag {
                1 => {
                    let len = r.u16()? as usize;
                    Constant::Utf8(r.take(len)?)
                }
                7 => Constant::Class(r.u16()?),
                8 | 16 | 19 | 20 => {
                    r.skip(2)?;
                    Constant::Other
                }
                15 => {
                    r.skip(3)?;
                    Constant::Other
                }
                3 | 4 | 9..=12 | 17 | 18 => {
                    r.skip(4)?;
                    Constant::Other
                }
                5 | 6 => {
                    // long and double take up two pool entries
                    r.skip(8)?;
                    pool.push(Constant::Other);
                    Constant::Other
                }
                _ => return None,
            };
            pool.push(constant);
        }
        Some(Self(pool))
    }

    fn utf8(&self, index: u16) -> Option<String> {
        match self.0.get(index as usize)? {
            Constant::Utf8(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        }
    }

    fn class(&self, index: u16) -> Option<String> {
        match self.0.get(index as usize)? {
            Constant::Class(name) => self.utf8(*name),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/classes/Sample.class");
    const COLOR: &[u8] = include_bytes!("../tests/fixtures/classes/Sample$Color.class");

    #[test]
    fn reads_class_header() {
        let c = ClassFile::parse(SAMPLE).unwrap();
        assert_eq!(c.name, "fixture/Sample");
        assert_eq!(c.super_name.as_deref(), Some("java/lang/Object"));
        assert_eq!(c.interfaces, ["java/lang/Runnable"]);
        assert!(c.flags & ABSTRACT != 0);
        assert!(c.signature.unwrap().starts_with("<T::Ljava/lang/Comparable<TT;>;>"));
    }

    #[test]
    fn reads_members_with_types_and_parameter_names() {
        let c = ClassFile::parse(SAMPLE).unwrap();
        let fields: Vec<_> = c.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(fields, ["LIMIT", "items", "hidden"]);
        let method = |n: &str| c.methods.iter().find(|m| m.name == n).unwrap();
        let group = method("group");
        assert_eq!(group.params, ["values", "size"]);
        assert_eq!(group.descriptor, "(Ljava/util/List;I)Ljava/util/Map;");
        assert_eq!(
            group.signature.as_deref(),
            Some("(Ljava/util/List<TT;>;I)Ljava/util/Map<Ljava/lang/String;[TT;>;")
        );
        assert!(method("old").deprecated);
        assert!(method("old").flags & VARARGS != 0);
        assert_eq!(method("area").params, ["width", "height"]);
    }

    #[test]
    fn parameter_names_come_from_debug_info_too() {
        let m = Member {
            name: "f".into(),
            descriptor: "(J[Ljava/lang/String;I)V".into(),
            signature: None,
            flags: 0,
            deprecated: false,
            params: Vec::new(),
            throws: Vec::new(),
        };
        let locals = [(0, "this"), (1, "a"), (3, "b"), (4, "c")].map(|(s, n)| (s, n.to_owned()));
        assert_eq!(params_from_locals(&m, &locals).unwrap(), ["a", "b", "c"]);
        assert_eq!(params_from_locals(&m, &locals[..2]), None);
    }

    #[test]
    fn nested_enum_has_its_real_flags() {
        let c = ClassFile::parse(COLOR).unwrap();
        assert_eq!(c.name, "fixture/Sample$Color");
        assert!(c.flags & ENUM != 0 && c.flags & STATIC != 0);
    }

    #[test]
    fn damaged_files_are_rejected_without_panicking() {
        for len in 0..SAMPLE.len() {
            assert_eq!(ClassFile::parse(&SAMPLE[..len]), None);
        }
    }
}
