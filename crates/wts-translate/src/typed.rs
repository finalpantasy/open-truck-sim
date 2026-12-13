//! Typed wrappers generated from the manifest alone (so they exist, returning `None`, when no game is present):
//! one struct per translated function with a field per value argument, scalar field and array, named by role,
//! and a `call` that builds the call by role, runs the translated code and writes every field back.

use std::fmt::Write as _;

use crate::manifest::{elem_size, ArgKind, FieldKind, FnEntry, Manifest};

fn camel(name: &str) -> String {
    name.split('_').map(|w| w[..1].to_uppercase() + &w[1..]).collect()
}

fn rust_ty(ty: &str) -> String {
    match ty.split_once('x') {
        Some((t, n)) => format!("[{t}; {n}]"),
        None => ty.to_string(),
    }
}

fn one(f: &FnEntry, o: &mut String) {
    let ty = camel(&f.name);
    let up = f.name.to_uppercase();
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut sets = String::new();
    let mut gets = String::new();
    for a in &f.args {
        if let ArgKind::Value(t) = &a.kind {
            fields.push((a.role.clone(), rust_ty(t)));
            writeln!(sets, "            c.set({:?}, Elem::to_bits(&self.{}));", a.role, a.role).unwrap();
        }
    }
    for n in &f.nodes {
        for fl in &n.fields {
            match &fl.kind {
                FieldKind::Scalar(t) if elem_size(t).unwrap() > 8 => {
                    let z = elem_size(t).unwrap();
                    fields.push((fl.role.clone(), rust_ty(t)));
                    writeln!(sets, "            {{ let mut v = Vec::new(); self.{}.put(&mut v); v.resize(16, 0); c.set_wide({:?}, u128::from_le_bytes(v.try_into().unwrap())); }}", fl.role, fl.role).unwrap();
                    writeln!(gets, "                self.{} = Elem::take(&c.get_wide({:?}).to_le_bytes()[..{z}]);", fl.role, fl.role).unwrap();
                }
                FieldKind::Scalar(t) => {
                    fields.push((fl.role.clone(), rust_ty(t)));
                    writeln!(sets, "            c.set({:?}, Elem::to_bits(&self.{}));", fl.role, fl.role).unwrap();
                    writeln!(gets, "                self.{} = Elem::from_bits(c.get({:?}));", fl.role, fl.role).unwrap();
                }
                FieldKind::Array { elem, stride, .. } => {
                    fields.push((fl.role.clone(), format!("Vec<{}>", rust_ty(elem))));
                    debug_assert!(elem_size(elem).is_some());
                    writeln!(sets, "            c.set_array({:?}, &elems_to_bytes(&self.{}, {stride}));", fl.role, fl.role).unwrap();
                    writeln!(gets, "                self.{} = bytes_to_elems(&c.array({:?}), {stride});", fl.role, fl.role).unwrap();
                }
                FieldKind::Ptr(_) | FieldKind::Fn(_) => {}
            }
        }
    }
    for (role, t) in f.globals.iter().filter(|g| !g.1.starts_with("ptr ")) {
        fields.push((role.clone(), rust_ty(t)));
        writeln!(sets, "            c.set({role:?}, Elem::to_bits(&self.{role}));").unwrap();
    }
    let (ret_ty, ret_expr) = match &f.ret {
        None => ("()".to_string(), "()".to_string()),
        Some((0, t)) => (rust_ty(t), "Elem::from_bits(c.regs.gpr[0])".to_string()),
        Some((_, t)) => (rust_ty(t), "Elem::from_bits(c.regs.xmm[0] as u64)".to_string()),
    };
    writeln!(o, "/// Stock `{}` translated from the player's executable: arguments and fields by manifest role.", f.name).unwrap();
    writeln!(o, "#[derive(Clone, Debug, Default, PartialEq)]\npub struct {ty} {{").unwrap();
    for (r, t) in &fields {
        writeln!(o, "    pub {r}: {t},").unwrap();
    }
    writeln!(o, "}}\n\nimpl {ty} {{").unwrap();
    writeln!(o, "    /// Run the translated function; afterwards every field and array holds its value after the call.").unwrap();
    writeln!(o, "    /// `None` when the function was not translated (see `STATUS`).").unwrap();
    writeln!(o, "    pub fn call(&mut self) -> Option<Result<{ret_ty}, Trap>> {{").unwrap();
    writeln!(o, "        #[cfg(stock_translated)]\n        {{").unwrap();
    writeln!(o, "            let mut c = Call::new(generated::{up}_LAYOUT);").unwrap();
    o.push_str(&sets);
    writeln!(o, "            let r = c.run(|m, g| generated::{}(m, g));", f.name).unwrap();
    writeln!(o, "            Some(r.map(|()| {{").unwrap();
    o.push_str(&gets);
    writeln!(o, "                {ret_expr}\n            }}))\n        }}").unwrap();
    writeln!(o, "        #[cfg(not(stock_translated))]\n        {{\n            None\n        }}\n    }}\n}}\n").unwrap();
}

/// Rust source of every function's wrapper (included by `wts-translated`).
pub fn wrappers(m: &Manifest) -> String {
    let mut o = String::from("#[allow(unused_imports)]\nuse wts_translate::rt::{bytes_to_elems, elems_to_bytes, Call, Elem};\n\n");
    for f in &m.functions {
        one(f, &mut o);
    }
    o
}
