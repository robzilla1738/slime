//! Canonical [`ExportModule`] builders matching Slime's golden examples.

use crate::abi::{
    AbiEnum, AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BudgetDecl,
    ExportModule, OpaqueHandle,
};

/// Builds the [`ExportModule`] matching `examples/05_web_physics_lib.slime`
/// (plus an opaque `PhysicsWorld` handle demonstrating `.dispose()` lifecycle interop).
pub fn web_physics_lib_module() -> ExportModule {
    let mut m = ExportModule::new("web_physics_lib");
    m.doc = Some("Drop-in 2D physics & math library matching examples/05_web_physics_lib.slime.".to_string());
    m.budget = BudgetDecl {
        max_binary_kb: Some(1024.0),
        max_gzip_kb: Some(32.0),
        max_code_kb: Some(16.0),
    };

    let err_enum = m.add_enum(AbiEnum {
        name: "PhysicsError".to_string(),
        doc: Some("Typed error codes returned by physics validation helpers.".to_string()),
        variants: vec![
            AbiEnumVariant {
                name: "InvalidMass".to_string(),
                payload: None,
                tag: 0,
            },
            AbiEnumVariant {
                name: "InvalidRadius".to_string(),
                payload: None,
                tag: 1,
            },
            AbiEnumVariant {
                name: "InvalidTimeStep".to_string(),
                payload: None,
                tag: 2,
            },
        ],
    });

    let body_ty = m.add_struct(AbiStruct {
        name: "Body2D".to_string(),
        doc: Some("Dynamic or static 2D circular body.".to_string()),
        fields: vec![
            AbiField {
                name: "pos".to_string(),
                ty: AbiType::Vec2,
                doc: None,
            },
            AbiField {
                name: "vel".to_string(),
                ty: AbiType::Vec2,
                doc: None,
            },
            AbiField {
                name: "inv_mass".to_string(),
                ty: AbiType::F32,
                doc: None,
            },
            AbiField {
                name: "radius".to_string(),
                ty: AbiType::F32,
                doc: None,
            },
        ],
    });

    let aabb_ty = m.add_struct(AbiStruct {
        name: "Aabb2D".to_string(),
        doc: Some("Axis-aligned 2D bounding box.".to_string()),
        fields: vec![
            AbiField {
                name: "min".to_string(),
                ty: AbiType::Vec2,
                doc: None,
            },
            AbiField {
                name: "max".to_string(),
                ty: AbiType::Vec2,
                doc: None,
            },
        ],
    });

    let hit_ty = m.add_struct(AbiStruct {
        name: "CollisionHit".to_string(),
        doc: Some("Contact normal and penetration depth.".to_string()),
        fields: vec![
            AbiField {
                name: "normal".to_string(),
                ty: AbiType::Vec2,
                doc: None,
            },
            AbiField {
                name: "depth".to_string(),
                ty: AbiType::F32,
                doc: None,
            },
        ],
    });

    let world_handle = m.add_handle(OpaqueHandle {
        name: "PhysicsWorld".to_string(),
        destroy_symbol: "slime_physics_world_destroy".to_string(),
        doc: Some("Opaque owned physics world handle.".to_string()),
    });

    m.add_function(AbiFunc {
        name: "validate_body".to_string(),
        export_symbol: "validate_body".to_string(),
        params: vec![
            AbiParam { name: "pos".to_string(), ty: AbiType::Vec2 },
            AbiParam { name: "vel".to_string(), ty: AbiType::Vec2 },
            AbiParam { name: "mass".to_string(), ty: AbiType::F32 },
            AbiParam { name: "radius".to_string(), ty: AbiType::F32 },
        ],
        ret: AbiType::Result {
            ok: Box::new(AbiType::Struct(body_ty)),
            err: Box::new(AbiType::Enum(err_enum)),
        },
        no_alloc: false,
        doc: Some("Constructs a validated Body2D or returns PhysicsError.".to_string()),
    });

    m.add_function(AbiFunc {
        name: "integrate_body".to_string(),
        export_symbol: "integrate_body".to_string(),
        params: vec![
            AbiParam { name: "body".to_string(), ty: AbiType::Struct(body_ty) },
            AbiParam { name: "force".to_string(), ty: AbiType::Vec2 },
            AbiParam { name: "dt".to_string(), ty: AbiType::F32 },
        ],
        ret: AbiType::Struct(body_ty),
        no_alloc: true,
        doc: None,
    });

    m.add_function(AbiFunc {
        name: "integrate_batch".to_string(),
        export_symbol: "slime_physics_integrate_batch".to_string(),
        params: vec![
            AbiParam {
                name: "bodies".to_string(),
                ty: AbiType::Slice {
                    elem: Box::new(AbiType::Struct(body_ty)),
                    mutable: true,
                },
            },
            AbiParam { name: "gravity".to_string(), ty: AbiType::Vec2 },
            AbiParam { name: "dt".to_string(), ty: AbiType::F32 },
        ],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });

    m.add_function(AbiFunc {
        name: "aabb_from_body".to_string(),
        export_symbol: "aabb_from_body".to_string(),
        params: vec![AbiParam { name: "body".to_string(), ty: AbiType::Struct(body_ty) }],
        ret: AbiType::Struct(aabb_ty),
        no_alloc: true,
        doc: None,
    });

    m.add_function(AbiFunc {
        name: "aabb_intersects".to_string(),
        export_symbol: "aabb_intersects".to_string(),
        params: vec![
            AbiParam { name: "a".to_string(), ty: AbiType::Struct(aabb_ty) },
            AbiParam { name: "b".to_string(), ty: AbiType::Struct(aabb_ty) },
        ],
        ret: AbiType::Bool,
        no_alloc: true,
        doc: None,
    });

    m.add_function(AbiFunc {
        name: "circle_overlap".to_string(),
        export_symbol: "circle_overlap".to_string(),
        params: vec![
            AbiParam { name: "a".to_string(), ty: AbiType::Struct(body_ty) },
            AbiParam { name: "b".to_string(), ty: AbiType::Struct(body_ty) },
        ],
        ret: AbiType::Option(Box::new(AbiType::Struct(hit_ty))),
        no_alloc: true,
        doc: None,
    });

    m.add_function(AbiFunc {
        name: "resolve_impulse".to_string(),
        export_symbol: "resolve_impulse".to_string(),
        params: vec![
            AbiParam { name: "a".to_string(), ty: AbiType::Struct(body_ty) },
            AbiParam { name: "b".to_string(), ty: AbiType::Struct(body_ty) },
            AbiParam { name: "hit".to_string(), ty: AbiType::Struct(hit_ty) },
            AbiParam { name: "restitution".to_string(), ty: AbiType::F32 },
        ],
        ret: AbiType::Tuple(vec![AbiType::Struct(body_ty), AbiType::Struct(body_ty)]),
        no_alloc: true,
        doc: None,
    });

    m.add_function(AbiFunc {
        name: "safe_step_time".to_string(),
        export_symbol: "safe_step_time".to_string(),
        params: vec![AbiParam { name: "dt".to_string(), ty: AbiType::F32 }],
        ret: AbiType::Result {
            ok: Box::new(AbiType::F32),
            err: Box::new(AbiType::Enum(err_enum)),
        },
        no_alloc: false,
        doc: None,
    });

    m.add_function(AbiFunc {
        name: "world_create".to_string(),
        export_symbol: "slime_physics_world_create".to_string(),
        params: vec![],
        ret: AbiType::Handle(world_handle),
        no_alloc: false,
        doc: Some("Allocates a new PhysicsWorld handle; caller must call dispose().".to_string()),
    });

    m.add_function(AbiFunc {
        name: "world_step_count".to_string(),
        export_symbol: "slime_physics_world_step_count".to_string(),
        params: vec![AbiParam {
            name: "world".to_string(),
            ty: AbiType::Handle(world_handle),
        }],
        ret: AbiType::U32,
        no_alloc: true,
        doc: None,
    });

    m
}
