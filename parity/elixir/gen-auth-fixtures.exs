# Generates the Elixir-side credential fixtures for the `accounts` slice
# (crates/features/accounts/tests/fixtures/auth.json) and the Phoenix.Token
# stream-link fixture for `mydia-core` (crates/kernel/core/tests/fixtures/plug_crypto.json),
# and checks tokens issued by Rust against Guardian.
#
# Run from the Elixir checkout, with the test config (Guardian secret
# "test-secret-key-for-jwt-signing", bcrypt log_rounds 4, argon2 t=1 m=8).
# `--no-start` keeps the :mydia app (Repo, PubSub, ...) down: everything here
# is a pure function of the config.
#
#   cd ../mydia && MIX_ENV=test mix run --no-start <abs>/parity/elixir/gen-auth-fixtures.exs
#       writes the fixture JSON (hashes and tokens are random, so commit it once)
#   cd ../mydia && MIX_ENV=test mix run --no-start <abs>/parity/elixir/gen-auth-fixtures.exs <token>
#       prints Guardian's decode_and_verify result for <token>
#   cd ../mydia && MIX_ENV=test mix run --no-start <abs>/parity/elixir/gen-auth-fixtures.exs --media <token>
#       prints Mydia.RemoteAccess.MediaToken's decode_and_verify result for <token>
#   cd ../mydia && MIX_ENV=test mix run --no-start <abs>/parity/elixir/gen-auth-fixtures.exs --stream-link
#       writes only crates/kernel/core/tests/fixtures/plug_crypto.json (Phoenix.Token
#       stream links; the run without arguments writes it too)
#   cd ../mydia && MIX_ENV=test mix run --no-start <abs>/parity/elixir/gen-auth-fixtures.exs --stream-link <token>
#       prints MydiaWeb.StreamLink.verify's result for <token>

{:ok, _} = Application.ensure_all_started(:jose)
{:ok, _} = Application.ensure_all_started(:bcrypt_elixir)
{:ok, _} = Application.ensure_all_started(:argon2_elixir)

defmodule GenAuthFixtures do
  @user_id "11111111-1111-4111-8111-111111111111"
  # A paired device of that user (remote_devices.id).
  @device_id "22222222-2222-4222-8222-222222222222"
  @password "correct horse"
  # RFC 6238 appendix B's SHA-1 seed: 20 bytes.
  @totp_secret "12345678901234567890"
  # A step boundary (1_700_000_010 = 56_666_667 * 30).
  @totp_time 1_700_000_010
  @recovery_code "abcde23456"
  @fixture_out Path.expand("../../crates/features/accounts/tests/fixtures/auth.json", __DIR__)

  def user, do: %Mydia.Accounts.User{id: @user_id}

  def device, do: %Mydia.RemoteAccess.RemoteDevice{id: @device_id, user_id: @user_id}

  # Verbatim copy of the private `generate_api_key/0` in lib/mydia/accounts.ex
  # (tracked commit 870a9ecb0).
  def generate_api_key do
    random_part =
      :crypto.strong_rand_bytes(24)
      |> Base.encode64()
      |> binary_part(0, 32)
      |> String.replace(~r/[^A-Za-z0-9]/, "")
      |> String.slice(0, 32)

    random_part =
      if String.length(random_part) < 32 do
        padding =
          :crypto.strong_rand_bytes(32)
          |> Base.encode64()
          |> String.replace(~r/[^A-Za-z0-9]/, "")

        (random_part <> padding)
        |> String.slice(0, 32)
      else
        random_part
      end

    "mydia_ak_#{random_part}"
  end

  # Verbatim copy of the private `extract_key_prefix/1` in lib/mydia/accounts.ex.
  def extract_key_prefix(key) do
    case String.split(key, "_", parts: 3) do
      ["mydia", "ak", rest] -> "mydia_ak_#{String.slice(rest, 0, 8)}"
      _other -> String.slice(key, 0, 17)
    end
  end

  def generate do
    {:ok, token, claims} =
      Mydia.Auth.Guardian.encode_and_sign(user(), %{"device_id" => @device_id})

    {:ok, expired, expired_claims} =
      Mydia.Auth.Guardian.encode_and_sign(user(), %{}, ttl: {-1, :hour})

    # Media tokens (Mydia.RemoteAccess.MediaToken): default permissions,
    # stream only, and one already expired.
    {:ok, media_token, media_claims} = Mydia.RemoteAccess.MediaToken.create_token(device())

    {:ok, media_token_stream, media_stream_claims} =
      Mydia.RemoteAccess.MediaToken.create_token(device(), permissions: ["stream"])

    {:ok, media_token_expired, media_expired_claims} =
      Mydia.RemoteAccess.MediaToken.create_token(device(), ttl: {-1, :hour})

    api_key = generate_api_key()
    endpoint = Application.fetch_env!(:mydia, MydiaWeb.Endpoint)

    fixture = %{
      "elixir_commit" => "870a9ecb0",
      "password" => @password,
      # Test config: log_rounds 4.
      "bcrypt_hash" => Bcrypt.hash_pwd_salt(@password),
      # Production cost.
      "bcrypt_hash_cost12" => Bcrypt.hash_pwd_salt(@password, log_rounds: 12),
      "jwt_secret" => "test-secret-key-for-jwt-signing",
      "user_id" => @user_id,
      "token" => token,
      "token_claims" => claims,
      "token_exp" => claims["exp"],
      "expired_token" => expired,
      "expired_token_claims" => expired_claims,
      "device_id" => @device_id,
      "media_token" => media_token,
      "media_token_claims" => media_claims,
      "media_token_stream" => media_token_stream,
      "media_token_stream_claims" => media_stream_claims,
      "media_token_expired" => media_token_expired,
      "media_token_expired_claims" => media_expired_claims,
      "api_key" => api_key,
      "api_key_prefix" => extract_key_prefix(api_key),
      # Test config: t_cost 1, m_cost 8.
      "api_key_hash" => Argon2.hash_pwd_salt(api_key),
      # Production defaults: t_cost 3, m_cost 16 (65536 KiB), parallelism 4.
      "api_key_hash_prod_params" => Argon2.hash_pwd_salt(api_key, t_cost: 3, m_cost: 16),
      # TOTP: the test endpoint's secret_key_base, a raw secret (hex), its
      # encrypted form as stored in users.totp_secret, and the codes for the
      # step at totp_time and the step before it.
      "secret_key_base" => endpoint[:secret_key_base],
      "totp_secret_hex" => Base.encode16(@totp_secret, case: :lower),
      "totp_secret_encrypted" => Mydia.Accounts.Totp.encrypt(@totp_secret),
      "totp_time" => @totp_time,
      "totp_code" => NimbleTOTP.verification_code(@totp_secret, time: @totp_time),
      "totp_code_previous" => NimbleTOTP.verification_code(@totp_secret, time: @totp_time - 30),
      # A normalized recovery code and its user_recovery_codes.code_hash.
      "recovery_code" => @recovery_code,
      "recovery_code_hash" => Bcrypt.hash_pwd_salt(@recovery_code)
    }

    File.mkdir_p!(Path.dirname(@fixture_out))
    File.write!(@fixture_out, Jason.encode_to_iodata!(fixture, pretty: true))
    IO.puts("wrote #{@fixture_out}")
  end

  # Stream links (MydiaWeb.StreamLink): Phoenix.Token over {user_id, file_id}
  # with salt "external stream", signed with the test endpoint's
  # secret_key_base. The token signed at a fixed time is deterministic, so
  # Rust must reproduce it byte for byte; the others cover the defaults.
  @stream_salt "external stream"
  @stream_file_id "33333333-3333-4333-8333-333333333333"
  # Seconds; Plug.Crypto stores milliseconds.
  @stream_signed_at 1_700_000_000
  @stream_fixture_out Path.expand(
                        "../../crates/kernel/core/tests/fixtures/plug_crypto.json",
                        __DIR__
                      )

  def generate_stream_link do
    # Phoenix.Token reads the key from the endpoint's config table; start the
    # endpoint (test config: no server) so the real MydiaWeb.Endpoint signs.
    {:ok, _} = Application.ensure_all_started(:phoenix)
    {:ok, _} = MydiaWeb.Endpoint.start_link()
    data = {@user_id, @stream_file_id}
    endpoint = Application.fetch_env!(:mydia, MydiaWeb.Endpoint)

    fixed =
      Phoenix.Token.sign(MydiaWeb.Endpoint, @stream_salt, data, signed_at: @stream_signed_at)

    infinity =
      Phoenix.Token.sign(MydiaWeb.Endpoint, @stream_salt, data,
        signed_at: @stream_signed_at,
        max_age: :infinity
      )

    now = Phoenix.Token.sign(MydiaWeb.Endpoint, @stream_salt, data)

    file = %Mydia.Library.MediaFile{
      id: @stream_file_id,
      relative_path: "Films/Amélie (2001) #1 [x].mkv",
      library_path: nil
    }

    fixture = %{
      "elixir_commit" => "870a9ecb0",
      "secret_key_base" => endpoint[:secret_key_base],
      "salt" => @stream_salt,
      "user_id" => @user_id,
      "file_id" => @stream_file_id,
      "signed_at_ms" => @stream_signed_at * 1000,
      # term_to_binary({{user_id, file_id}, signed_at_ms, 86400}), hex.
      "payload_hex" =>
        Base.encode16(:erlang.term_to_binary({data, @stream_signed_at * 1000, 86400}),
          case: :lower
        ),
      "token_fixed" => fixed,
      "token_infinity" => infinity,
      "token_now" => now,
      "stream_link_path" => MydiaWeb.StreamLink.path(@user_id, file)
    }

    File.mkdir_p!(Path.dirname(@stream_fixture_out))
    File.write!(@stream_fixture_out, Jason.encode_to_iodata!(fixture, pretty: true))
    IO.puts("wrote #{@stream_fixture_out}")
  end

  def verify_stream_link(token) do
    {:ok, _} = Application.ensure_all_started(:phoenix)
    {:ok, _} = MydiaWeb.Endpoint.start_link()
    IO.inspect(MydiaWeb.StreamLink.verify(token), label: "StreamLink.verify")
  end

  def verify(token) do
    IO.inspect(Mydia.Auth.Guardian.decode_and_verify(token), label: "decode_and_verify")
  end

  def verify_media(token) do
    IO.inspect(
      Mydia.RemoteAccess.MediaToken.decode_and_verify(token, %{"typ" => "media_access"}),
      label: "media decode_and_verify"
    )
  end
end

case System.argv() do
  [] ->
    GenAuthFixtures.generate()
    GenAuthFixtures.generate_stream_link()

  ["--stream-link"] -> GenAuthFixtures.generate_stream_link()
  ["--stream-link", token] -> GenAuthFixtures.verify_stream_link(token)
  [token] -> GenAuthFixtures.verify(token)
  ["--media", token] -> GenAuthFixtures.verify_media(token)
end
