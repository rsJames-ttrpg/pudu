# The shared toolchain file `[buck] toolchain_bzl` names in
# apps/web/pudu.toml. The generated pudu.bzl loads `NodeToolchainInfo` from
# here, so a toolchain built on it is one every pudu tree in the cell accepts.

NodeToolchainInfo = provider(fields = {"node": provider_field(typing.Any, default = None)})

def _custom_node_toolchain_impl(ctx):
    return [
        DefaultInfo(),
        NodeToolchainInfo(node = RunInfo(args = [ctx.attrs.node])),
    ]

custom_node_toolchain = rule(
    impl = _custom_node_toolchain_impl,
    attrs = {"node": attrs.source()},
    is_toolchain_rule = True,
)
