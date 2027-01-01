//! Check the live registry, in addition to the public accounting totals.
use super::*;
use crate::trampoline::{with_scoped_host, DispatchTable};
use slime_mir::{BufferLayout, ElemTypeId, Module, TableDef, TableId, TableTypeDef};

#[test]
fn borrowed_read_does_not_clone_and_take_keeps_the_original_child() {
    let mut module = Module::new("nested table");
    for (i, elem_ty) in [Type::U32, Type::Table(ElemTypeId(0))]
        .into_iter()
        .enumerate()
    {
        let id = ElemTypeId(i as u32);
        module.table_types.push(TableTypeDef {
            buffer: (i == 0).then_some(BufferLayout { narrow_bits: None }),
            id,
            name: format!("row_{i}"),
            elem_ty,
        });
        module.tables.push(TableDef {
            id: TableId(i as u32),
            name: format!("owner_{i}"),
            elem_type: id,
        });
    }
    let mut host = JitHostState::new(Arc::new(module)).expect("host");
    let dispatch = DispatchTable::new(0);
    let mut table = [0; 8];
    let mut ids = [[0; 12]; 3];
    let mut children = [[0; 8]; 3];
    with_scoped_host(&dispatch, &mut host, 8, |ctx| {
        assert_eq!(rt_table_new(ctx, 1, 3, table.as_mut_ptr()), ok());
        let parent = u64::from_ne_bytes(table);
        for i in 0..3 {
            assert_eq!(rt_table_new(ctx, 0, 1, children[i].as_mut_ptr()), ok());
            assert_eq!(
                rt_table_insert(ctx, parent, children[i].as_ptr(), 8, ids[i].as_mut_ptr()),
                ok()
            );
        }
    });
    let parent = u64::from_ne_bytes(table);
    let next = host.next_table_handle;
    let mut row = [0; 8];
    with_scoped_host(&dispatch, &mut host, 8, |ctx| {
        assert_eq!(
            rt_table_remove(ctx, parent, ids[1].as_ptr(), std::ptr::null_mut()),
            ok()
        );
        assert_eq!(
            rt_table_get(ctx, parent, ids[2].as_ptr(), row.as_mut_ptr(), 8),
            ok()
        );
        assert_eq!(row, children[2]);
        assert_eq!(rt_table_get_at(ctx, parent, 1, row.as_mut_ptr(), 8), ok());
        assert_eq!(row, children[2]);
        assert_eq!(
            rt_table_take(ctx, parent, ids[0].as_ptr(), row.as_mut_ptr(), 8, 1),
            ok()
        );
        assert_eq!(row, children[0]);
    });
    assert_eq!(host.next_table_handle, next);
    assert_eq!(host.buffers.len(), 2);
    let returned = host.fetch_table(parent).expect("snapshot");
    assert!(matches!(returned.read_row(0), Value::Table(_)));
    let duplicate = host
        .register_table(&returned)
        .expect("external registration");
    assert_eq!(host.buffers.len(), 3);
    let imported = host
        .register_columns(&Type::Table(ElemTypeId(0)), &returned.into_columns())
        .expect("nested column registration");
    assert_eq!(host.buffers.len(), 4);
    let exported = host.fetch_columns(imported).expect("nested column export");
    assert!(matches!(exported.read_row(0), Value::Table(_)));
    host.release_columns(&[imported]);
    assert!(host.columns.is_empty());
    assert_eq!(host.buffers.len(), 3);
    host.release_tables(&[parent, duplicate]);
    assert!(host.tables.is_empty());
    assert_eq!(host.buffers.len(), 1);
    assert!(host.buffers.contains_key(&u64::from_ne_bytes(children[0])));
    host.release_tables(&[u64::from_ne_bytes(row)]);
    assert!(host.buffers.is_empty());
}
