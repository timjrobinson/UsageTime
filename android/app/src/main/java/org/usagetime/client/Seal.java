package org.usagetime.client;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.SecureRandom;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.Mac;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;

/**
 * Sealed uploads: the token is never sent. Both sides derive a key from it,
 * the upload is encrypted with that key, and only an answer encrypted with it
 * counts, which only a server that has the token can produce. The format is
 * described in crates/common/src/seal.rs, whose test checks the same bytes
 * as SealTest.
 */
final class Seal {
    static final int NONCE = 12;
    private static final int TAG_BITS = 128;
    private static final byte[] KEY_LABEL = "usagetime sealed ingest v1".getBytes(StandardCharsets.UTF_8);
    private static final byte[] REQUEST = "request".getBytes(StandardCharsets.UTF_8);
    private static final byte[] RESPONSE = "response".getBytes(StandardCharsets.UTF_8);

    private final SecretKeySpec key;

    Seal(String token) throws GeneralSecurityException {
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(token.getBytes(StandardCharsets.UTF_8), "HmacSHA256"));
        key = new SecretKeySpec(mac.doFinal(KEY_LABEL), "AES");
    }

    static byte[] nonce() {
        byte[] nonce = new byte[NONCE];
        new SecureRandom().nextBytes(nonce);
        return nonce;
    }

    /** The body to POST. The nonce must be new for every request. */
    byte[] sealRequest(byte[] nonce, byte[] plain) throws GeneralSecurityException {
        return seal(nonce, REQUEST, plain);
    }

    /** Throws when the answer was not made with the token, or answers another request. */
    byte[] openResponse(byte[] requestNonce, byte[] body) throws GeneralSecurityException {
        return open(responseAad(requestNonce), body);
    }

    // The server's half, here so that the tests can play its part.

    byte[] openRequest(byte[] body) throws GeneralSecurityException {
        return open(REQUEST, body);
    }

    byte[] sealResponse(byte[] nonce, byte[] requestNonce, byte[] plain) throws GeneralSecurityException {
        return seal(nonce, responseAad(requestNonce), plain);
    }

    private byte[] seal(byte[] nonce, byte[] aad, byte[] plain) throws GeneralSecurityException {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key, new GCMParameterSpec(TAG_BITS, nonce));
        cipher.updateAAD(aad);
        byte[] text = cipher.doFinal(plain);
        byte[] body = Arrays.copyOf(nonce, NONCE + text.length);
        System.arraycopy(text, 0, body, NONCE, text.length);
        return body;
    }

    private byte[] open(byte[] aad, byte[] body) throws GeneralSecurityException {
        if (body.length < NONCE + TAG_BITS / 8) {
            throw new GeneralSecurityException("too short to be sealed");
        }
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(TAG_BITS, body, 0, NONCE));
        cipher.updateAAD(aad);
        return cipher.doFinal(body, NONCE, body.length - NONCE);
    }

    private static byte[] responseAad(byte[] requestNonce) {
        byte[] aad = Arrays.copyOf(RESPONSE, RESPONSE.length + NONCE);
        System.arraycopy(requestNonce, 0, aad, RESPONSE.length, NONCE);
        return aad;
    }
}
