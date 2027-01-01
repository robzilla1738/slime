//! Closed four-way heaps consume the source vector as backing storage.
use super::{is_float_type_name, is_int_type_name, BloodCtx, Expr};

impl BloodCtx<'_> {
    pub(super) fn heap_element(&self, args: &[(bool, bool, Expr)]) -> Option<String> {
        let [(_, true, source)] = args else {
            return None;
        };
        let ty = self.infer_expr_type(source)?;
        let elem = ty.strip_prefix("Vec<")?.strip_suffix('>')?;
        (self.ord_fields.contains_key(elem) || is_int_type_name(elem) || is_float_type_name(elem))
            .then(|| elem.into())
    }

    pub(super) fn render_max_heap(&mut self, args: &[(bool, bool, Expr)]) -> Option<String> {
        let elem = self.heap_element(args)?;
        let heap = format!("_BloodHeap_{elem}");
        let mut compare = String::new();
        if let Some(fields) = self.ord_fields.get(&elem) {
            for (field, ty) in fields {
                if !is_int_type_name(ty) && !is_float_type_name(ty) {
                    return None;
                }
                compare.push_str(&format!(
                    "if a.{field} != b.{field} {{return a.{field} < b.{field}}}\n"
                ));
            }
            compare.push_str("false");
        } else {
            compare.push_str("a < b");
        }
        self.declare(
            &heap,
            &format!(
                "struct {heap} {{ data:Vec<{elem}> }}

fn {heap}_less(a:{elem}, b:{elem})->bool {{
    {compare}
}}

impl {heap} {{
    fn sift(mut self, at:usize) {{
        let n=self.data.len()
        let mut root=at
        while n>=2usize && root <= (n-2usize)/4usize {{
            let child=root*4usize+1usize
            let mut best=child
            for j in 1usize..(n-child).min(4usize) {{
                if {heap}_less(self.data[best], self.data[child+j]) {{ best=child+j }}
            }}
            if !{heap}_less(self.data[root],self.data[best]) {{break}}
            self.data.swap(root,best)
            root=best
        }}
    }}
    fn from_vec(take values:Vec<{elem}>)->{heap} {{
        let mut out={heap} {{data:values}}
        if out.data.len()>1usize {{
            let mut i=(out.data.len()-2usize)/4usize+1usize
            while i>0usize {{i-=1usize
                out.sift(i)
            }}
        }}
        out
    }}
    fn pop(mut self)->Option<{elem}> {{
        if self.data.len()==0usize {{return None}}
        self.data.swap(0usize,self.data.len()-1usize)
        let top=self.data.pop()
        self.sift(0usize)
        top
    }}
}}"
            ),
        );
        Some(format!(
            "{heap}.from_vec(take {})",
            self.render_expr(&args[0].2, None)
        ))
    }
}
