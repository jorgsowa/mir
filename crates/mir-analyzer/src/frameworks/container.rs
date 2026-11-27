//! Service containers: `$container->get(Foo::class)` returns a `Foo`.

use crate::db::MirDatabase;
use mir_types::{Atomic, Type};

const CONTAINERS: [&str; 2] = [
    "Psr\\Container\\ContainerInterface",
    "Symfony\\Component\\DependencyInjection\\ContainerInterface",
];

/// The service `get($id)` returns when `$id` names a class and the declared return type
/// says nothing more than `mixed` or `object`.
pub(crate) fn service_type(
    db: &dyn MirDatabase,
    receiver: &str,
    method: &str,
    arg_types: &[Type],
    declared: &Type,
) -> Option<Type> {
    // A second argument to Symfony's `get()` can ask for null instead of an exception.
    let [id] = arg_types else { return None };
    if !method.eq_ignore_ascii_case("get") || !is_unspecific_object(declared) {
        return None;
    }
    let [Atomic::TClassString(Some(class))] = id.types.as_slice() else {
        return None;
    };
    if !crate::db::class_exists(db, class.as_str())
        || !CONTAINERS
            .iter()
            .any(|c| crate::db::extends_or_implements(db, receiver, c))
    {
        return None;
    }
    Some(Type::single(Atomic::TNamedObject {
        fqcn: *class,
        type_params: Default::default(),
    }))
}

fn is_unspecific_object(ty: &Type) -> bool {
    ty.is_mixed()
        || ty
            .types
            .iter()
            .all(|a| matches!(a, Atomic::TObject | Atomic::TNull | Atomic::TMixed))
}
