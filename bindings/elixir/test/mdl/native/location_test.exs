defmodule MDL.Native.LocationTest do
  # Where a Hex install downloads its native library from: MDL_NATIVE_URL,
  # then `config :mdl, :native_url`, then the release, `{version}` in each
  # the package's version. Not async: two tests set the env var and the
  # config, which every test shares.
  use ExUnit.Case, async: false

  alias MDL.Native.Location

  @file_name "libmdl_nif-v9.8.7-nif-2.15-x86_64-apple-darwin.so.tar.gz"

  test "without the env var or the config, the release of the package's version" do
    assert Location.location(nil, nil, "9.8.7") ==
             {"https://github.com/zthacker/mdl/releases/download/v9.8.7", []}
  end

  test "the config's URL, or its URL and headers, with {version} replaced" do
    assert Location.location(nil, "https://mirror.test/mdl/v{version}", "9.8.7") ==
             {"https://mirror.test/mdl/v9.8.7", []}

    headers = [{"authorization", {:env, "MIRROR_AUTH"}}, {"x-mirror", "eu"}]

    assert Location.location(nil, {"http://10.0.0.5:8080/{version}/{version}", headers}, "1.0.0") ==
             {"http://10.0.0.5:8080/1.0.0/1.0.0", headers}

    # A URL without {version} is a directory for one version.
    assert Location.location(nil, "https://mirror.test/fixed", "9.8.7") ==
             {"https://mirror.test/fixed", []}
  end

  test "the env var replaces the whole location, the config's headers too" do
    config = {"https://private.test/mdl", [{"authorization", "Bearer t0ken"}]}

    assert Location.location("http://ci-cache.test/v{version}", config, "9.8.7") ==
             {"http://ci-cache.test/v9.8.7", []}
  end

  test "a location that isn't an http or https URL is refused, naming where it's from" do
    for {env, config, source} <- [
          {"ftp://mirror.test/mdl", nil, "MDL_NATIVE_URL"},
          {"mirror.test/mdl", nil, "MDL_NATIVE_URL"},
          {nil, "file:///srv/mdl", "config :mdl, :native_url"},
          {nil, {"https://", []}, "config :mdl, :native_url"}
        ] do
      error = assert_raise ArgumentError, fn -> Location.location(env, config, "9.8.7") end
      assert error.message == "#{source} must be an http or https URL"
    end
  end

  test "a config of another shape is refused, without showing its value" do
    shape =
      "config :mdl, :native_url must be a URL, or {URL, headers} with headers a list " <>
        "of {name, value}, each value a string or {:env, name}"

    for config <- [
          42,
          {"https://mirror.test", %{"authorization" => "s3cret"}},
          {"https://mirror.test", [{"authorization", 7}]},
          {"https://mirror.test", ["authorization: s3cret"]},
          {"https://mirror.test", [{"authorization", {:env, :s3cret}}]},
          {"https://mirror.test", [{"authorization", {:system, "s3cret"}}]},
          {:url, []}
        ] do
      error = assert_raise ArgumentError, fn -> Location.location(nil, config, "9.8.7") end
      assert error.message == shape
      refute error.message =~ "s3cret"
    end
  end

  describe "url/1, RustlerPrecompiled's callback" do
    setup do
      vars = ["MDL_NATIVE_URL", "MDL_TEST_MIRROR_AUTH"]
      env = Map.new(vars, &{&1, System.get_env(&1)})
      config = Application.fetch_env(:mdl, :native_url)

      on_exit(fn ->
        for {var, value} <- env do
          if value, do: System.put_env(var, value), else: System.delete_env(var)
        end

        case config do
          {:ok, value} -> Application.put_env(:mdl, :native_url, value)
          :error -> Application.delete_env(:mdl, :native_url)
        end
      end)
    end

    test "reads a header's value from the variable the config names, when it downloads" do
      System.delete_env("MDL_NATIVE_URL")
      System.put_env("MDL_TEST_MIRROR_AUTH", "Bearer t0ken")

      Application.put_env(
        :mdl,
        :native_url,
        {"https://mirror.test", [{"authorization", {:env, "MDL_TEST_MIRROR_AUTH"}}, {"x-a", "b"}]}
      )

      assert Location.url(@file_name) ==
               {"https://mirror.test/#{@file_name}",
                [{"authorization", "Bearer t0ken"}, {"x-a", "b"}]}

      # Unset or empty, the variable is an error that names it and the
      # header, nothing else.
      for value <- [nil, ""] do
        if value,
          do: System.put_env("MDL_TEST_MIRROR_AUTH", value),
          else: System.delete_env("MDL_TEST_MIRROR_AUTH")

        error = assert_raise ArgumentError, fn -> Location.url(@file_name) end

        assert error.message ==
                 "config :mdl, :native_url reads header authorization from " <>
                   "MDL_TEST_MIRROR_AUTH, which isn't set"
      end
    end

    test "appends the file name to the location's path, with its headers" do
      version = Mix.Project.config()[:version]
      System.delete_env("MDL_NATIVE_URL")
      headers = [{"authorization", "Bearer t0ken"}]
      Application.put_env(:mdl, :native_url, {"https://mirror.test/mdl/v{version}/", headers})

      assert Location.url(@file_name) ==
               {"https://mirror.test/mdl/v#{version}/#{@file_name}", headers}

      # Empty, the env var is unset.
      System.put_env("MDL_NATIVE_URL", "")
      assert {"https://mirror.test/" <> _, ^headers} = Location.url(@file_name)

      # A query stays after the path.
      System.put_env("MDL_NATIVE_URL", "http://127.0.0.1:4000?sig=abc")
      assert Location.url(@file_name) == {"http://127.0.0.1:4000/#{@file_name}?sig=abc", []}
    end

    test "the fingerprint is a hash of the env var and the config's URL, not its headers" do
      System.delete_env("MDL_NATIVE_URL")
      Application.delete_env(:mdl, :native_url)
      unset = Location.fingerprint()
      assert is_integer(unset)

      Application.put_env(:mdl, :native_url, {"https://mirror.test", [{"x-token", "a"}]})
      mirror = Location.fingerprint()
      Application.put_env(:mdl, :native_url, {"https://mirror.test", [{"x-token", "b"}]})
      assert Location.fingerprint() == mirror
      Application.put_env(:mdl, :native_url, "https://mirror.test")
      assert Location.fingerprint() == mirror
      Application.put_env(:mdl, :native_url, "https://other-mirror.test")
      other = Location.fingerprint()
      System.put_env("MDL_NATIVE_URL", "https://ci.test")
      env = Location.fingerprint()

      assert length(Enum.uniq([unset, mirror, other, env])) == 4
    end
  end
end
