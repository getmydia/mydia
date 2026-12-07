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

  # isa_baseline exists only in patches/wasmex. A NIF built without the patch
  # decodes the config, ignores the field and compiles for the host's CPU
  # features, so both engines would write the same artifact.
  test "the NIF honours isa_baseline (patches/wasmex is built in)" do
    {:ok, wasm} = Wasmex.Wat.to_wasm("(module (func (export \"f\")))")

    precompile = fn config ->
      {:ok, engine} = Wasmex.Engine.new(config)
      {:ok, artifact} = Wasmex.Engine.precompile_module(engine, wasm)
      artifact
    end

    assert precompile.(EngineConfig.runtime_config()) != precompile.(EngineConfig.ci_config()),
           "the Wasmex NIF ignores isa_baseline: build it from source with WASMEX_BUILD=1 " <>
             "and `mix deps.compile wasmex --force`"
  end
end
