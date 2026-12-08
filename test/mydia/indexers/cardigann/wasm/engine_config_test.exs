defmodule Mydia.Indexers.Cardigann.Wasm.EngineConfigTest do
  use ExUnit.Case, async: true

  alias Mydia.Indexers.Cardigann.Wasm.EngineConfig

  test "the runtime engine uses the Wasmex defaults" do
    assert EngineConfig.runtime_config() == %Wasmex.EngineConfig{}
  end

  test "the CI engine adds the portable baseline and differs in nothing else" do
    assert EngineConfig.ci_config() ==
             %{EngineConfig.runtime_config() | isa_baseline: true}
  end

  test "builds an engine from each config" do
    assert %Wasmex.Engine{} = Wasmex.Engine.new(EngineConfig.runtime_config()) |> elem(1)
    assert %Wasmex.Engine{} = Wasmex.Engine.new(EngineConfig.ci_config()) |> elem(1)
  end

  # isa_baseline exists only in patches/wasmex. The patched NIF decodes it as a
  # bool, so any other value fails to decode; a NIF built without the patch
  # never reads the field and builds the engine. Comparing artifacts compiled
  # with and without the baseline would not do: on an aarch64 host that detects
  # no optional features they are identical either way.
  test "the NIF reads isa_baseline (patches/wasmex is built in)" do
    config = %{EngineConfig.runtime_config() | isa_baseline: :not_a_boolean}

    assert_raise ErlangError, fn -> Wasmex.Engine.new(config) end
  end
end
