// Measure three choices for wrapping AES-256-GCM file keys. This is a lab fixture for K45.
package main

import (
	"bytes"
	"crypto/aes"
	"crypto/cipher"
	"crypto/hkdf"
	"crypto/rand"
	"crypto/sha256"
	"encoding/binary"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"syscall"
	"time"

	"filippo.io/age"
)

const chunkSize = 64 << 10
const keySize = 32

type sourceFile struct {
	rel  string
	size int64
}

type sample struct {
	Scheme       string  `json:"scheme"`
	Files        int     `json:"files"`
	SourceBytes  int64   `json:"source_bytes"`
	WrapBytes    int64   `json:"wrap_bytes"`
	CipherBytes  int64   `json:"cipher_bytes"`
	WallSeconds  float64 `json:"wall_seconds"`
	CPUSeconds   float64 `json:"cpu_seconds"`
	VerifySecond float64 `json:"verify_seconds"`
}

func inventory(root string) ([]sourceFile, error) {
	var files []sourceFile
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		if !entry.Type().IsRegular() {
			return fmt.Errorf("expected a regular file at %s", path)
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		files = append(files, sourceFile{rel, info.Size()})
		return nil
	})
	return files, err
}

func wrap(key []byte, recipient age.Recipient) ([]byte, error) {
	var envelope bytes.Buffer
	writer, err := age.Encrypt(&envelope, recipient)
	if err == nil {
		if _, err = writer.Write(key); err == nil {
			err = writer.Close()
		}
	}
	return envelope.Bytes(), err
}

func unwrap(envelope []byte, identity age.Identity) ([]byte, error) {
	reader, err := age.Decrypt(bytes.NewReader(envelope), identity)
	if err != nil {
		return nil, err
	}
	key, err := io.ReadAll(io.LimitReader(reader, keySize+1))
	if err == nil && len(key) != keySize {
		return nil, errors.New("unexpected content key length")
	}
	return key, err
}

func contentKey(root []byte, rel string) ([]byte, error) {
	return hkdf.Key(sha256.New, root, nil, "xs K45 file key\x00"+filepath.ToSlash(rel), keySize)
}

func aead(key []byte) (cipher.AEAD, error) {
	block, err := aes.NewCipher(key)
	if err != nil {
		return nil, err
	}
	return cipher.NewGCM(block)
}

func nonce(index uint64, last bool) [12]byte {
	var out [12]byte
	binary.BigEndian.PutUint64(out[3:11], index)
	if last {
		out[11] = 1
	}
	return out
}

func requireEOF(reader io.Reader) error {
	var extra [1]byte
	if _, err := io.ReadFull(reader, extra[:]); err != io.EOF {
		if err != nil {
			return err
		}
		return errors.New("unexpected trailing bytes")
	}
	return nil
}

func chunks(source *os.File, size int64, visit func([12]byte, []byte) error) error {
	buf := make([]byte, min(size, chunkSize))
	for index := uint64(0); ; index++ {
		length := min(size, chunkSize)
		part := buf[:length]
		if _, err := io.ReadFull(source, part); err != nil {
			return err
		}
		last := length == size
		if err := visit(nonce(index, last), part); err != nil {
			return err
		}
		if last {
			return requireEOF(source)
		}
		size -= length
	}
}

func encryptFile(source, destination string, file sourceFile, key, envelope []byte) (int64, int64, error) {
	in, err := os.Open(source)
	if err != nil {
		return 0, 0, err
	}
	defer in.Close()
	out, err := os.OpenFile(destination, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		return 0, 0, err
	}
	defer out.Close()
	var wrapped, written int64
	if len(envelope) > 0 {
		if err := binary.Write(out, binary.BigEndian, uint32(len(envelope))); err != nil {
			return 0, 0, err
		}
		if _, err := out.Write(envelope); err != nil {
			return 0, 0, err
		}
		wrapped = int64(4 + len(envelope))
		written = wrapped
	}
	cipher, err := aead(key)
	if err != nil {
		return 0, 0, err
	}
	aad := []byte(filepath.ToSlash(file.rel))
	var buffer []byte
	err = chunks(in, file.size, func(nonce [12]byte, clear []byte) error {
		buffer = cipher.Seal(buffer[:0], nonce[:], clear, aad)
		n, err := out.Write(buffer)
		written += int64(n)
		return err
	})
	return written, wrapped, errors.Join(err, out.Close())
}

func fileKey(file *os.File, identity age.Identity) ([]byte, error) {
	var length uint32
	if err := binary.Read(file, binary.BigEndian, &length); err != nil {
		return nil, err
	}
	if length == 0 || length > 64<<10 {
		return nil, errors.New("unexpected age envelope size")
	}
	envelope := make([]byte, length)
	if _, err := io.ReadFull(file, envelope); err != nil {
		return nil, err
	}
	return unwrap(envelope, identity)
}

func verifyFile(source, destination string, file sourceFile, rootKey []byte, identity age.Identity) error {
	in, err := os.Open(source)
	if err != nil {
		return err
	}
	defer in.Close()
	sealed, err := os.Open(destination)
	if err != nil {
		return err
	}
	defer sealed.Close()
	var key []byte
	if rootKey != nil {
		key, err = contentKey(rootKey, file.rel)
	} else {
		key, err = fileKey(sealed, identity)
	}
	if err != nil {
		return err
	}
	cipher, err := aead(key)
	if err != nil {
		return err
	}
	aad := []byte(filepath.ToSlash(file.rel))
	buffer := make([]byte, min(file.size, chunkSize)+int64(cipher.Overhead()))
	err = chunks(in, file.size, func(nonce [12]byte, expected []byte) error {
		part := buffer[:len(expected)+cipher.Overhead()]
		if _, err := io.ReadFull(sealed, part); err != nil {
			return err
		}
		clear, err := cipher.Open(part[:0], nonce[:], part, aad)
		if err == nil && !bytes.Equal(clear, expected) {
			return errors.New("decrypted content mismatch")
		}
		return err
	})
	if err != nil {
		return err
	}
	return requireEOF(sealed)
}

func cpuTime() (float64, error) {
	var usage syscall.Rusage
	err := syscall.Getrusage(syscall.RUSAGE_SELF, &usage)
	return float64(usage.Utime.Nano()+usage.Stime.Nano()) / 1e9, err
}

func run(source, scratch, scheme string) (sample, error) {
	var result sample
	result.Scheme = scheme
	files, err := inventory(source)
	if err != nil || len(files) == 0 {
		return result, errors.Join(err, errors.New("the source must be a nonempty tree of regular files"))
	}
	result.Files = len(files)
	destination, err := os.MkdirTemp(scratch, "k45-")
	if err != nil {
		return result, err
	}
	defer os.RemoveAll(destination)
	filesRoot := filepath.Join(destination, "files")
	var identity age.Identity
	var recipient age.Recipient
	switch scheme {
	case "x25519":
		key, err := age.GenerateX25519Identity()
		if err != nil {
			return result, err
		}
		identity, recipient = key, key.Recipient()
	case "hybrid", "run":
		key, err := age.GenerateHybridIdentity()
		if err != nil {
			return result, err
		}
		identity, recipient = key, key.Recipient()
	default:
		return result, fmt.Errorf("unknown scheme %q", scheme)
	}

	before, err := cpuTime()
	if err != nil {
		return result, err
	}
	start := time.Now()
	var rootKey []byte
	rootEnvelopePath := filepath.Join(destination, "run.age")
	if scheme == "run" {
		rootKey = make([]byte, keySize)
		rand.Read(rootKey)
		envelope, err := wrap(rootKey, recipient)
		if err != nil {
			return result, err
		}
		if err := os.WriteFile(rootEnvelopePath, envelope, 0600); err != nil {
			return result, err
		}
		result.WrapBytes, result.CipherBytes = int64(len(envelope)), int64(len(envelope))
	}
	var lastDirectory string
	for _, file := range files {
		dst := filepath.Join(filesRoot, file.rel)
		dir := filepath.Dir(dst)
		if dir != lastDirectory {
			if err := os.MkdirAll(dir, 0700); err != nil {
				return result, err
			}
			lastDirectory = dir
		}
		key := make([]byte, keySize)
		var envelope []byte
		if rootKey != nil {
			key, err = contentKey(rootKey, file.rel)
		} else {
			rand.Read(key)
			envelope, err = wrap(key, recipient)
		}
		if err != nil {
			return result, err
		}
		written, wrapped, err := encryptFile(filepath.Join(source, file.rel), dst, file, key, envelope)
		if err != nil {
			return result, fmt.Errorf("encrypt %s: %w", file.rel, err)
		}
		result.SourceBytes += file.size
		result.CipherBytes += written
		result.WrapBytes += wrapped
	}
	result.WallSeconds = time.Since(start).Seconds()
	after, err := cpuTime()
	if err != nil {
		return result, err
	}
	result.CPUSeconds = after - before

	start = time.Now()
	if rootKey != nil {
		envelope, err := os.ReadFile(rootEnvelopePath)
		if err != nil {
			return result, err
		}
		rootKey, err = unwrap(envelope, identity)
		if err != nil {
			return result, err
		}
	}
	for _, file := range files {
		if err := verifyFile(filepath.Join(source, file.rel), filepath.Join(filesRoot, file.rel), file, rootKey, identity); err != nil {
			return result, fmt.Errorf("verify %s: %w", file.rel, err)
		}
	}
	result.VerifySecond = time.Since(start).Seconds()
	return result, nil
}

func main() {
	source := flag.String("source", "", "source tree of regular files")
	scratch := flag.String("scratch", "", "directory for temporary encrypted copies")
	scheme := flag.String("scheme", "", "x25519, hybrid, or run")
	flag.Parse()
	if *source == "" || *scratch == "" || flag.NArg() != 0 {
		flag.Usage()
		os.Exit(2)
	}
	result, err := run(*source, *scratch, *scheme)
	if err == nil {
		err = json.NewEncoder(os.Stdout).Encode(result)
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
